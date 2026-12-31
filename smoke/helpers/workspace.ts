import fs from 'fs-extra';
import { mkdtemp, rm } from 'node:fs/promises';
import path from 'node:path';
import process from 'node:process';
import { dir, DirectoryResult } from 'tmp-promise';
import { expect } from 'vitest';
import { parse } from 'yaml';
import type { CliRunResult } from './cli.js';
import { runLotar } from './cli.js';
import { initGitRepository, runGitCommand, type GitCommandOptions } from './git.js';
import { oweCleanup } from './owed-cleanup.js';

export interface WorkspaceOptions {
    readonly name?: string;
    readonly seedFiles?: Record<string, string>;
    /// Parent directory for the temp workspace. Defaults to the OS temp dir;
    /// tests that need repo ancestry place it inside the checkout (e.g.
    /// under `target/`) so backend repo-root discovery walks to the real
    /// `.git` without any git command.
    readonly parentDir?: string;
}

export interface LotarCommandOptions {
    readonly env?: NodeJS.ProcessEnv;
    readonly timeout?: number;
    readonly acceptExitCodes?: readonly number[];
    readonly cwd?: string;
}

export interface AddTaskOptions extends LotarCommandOptions {
    readonly args?: readonly string[];
    /** How long the reported task's file may take to appear; 5 s by default. */
    readonly fileTimeoutMs?: number;
}

export interface CreatedTask {
    readonly id: string;
    readonly project: string;
    readonly sequence: string;
    readonly filePath: string;
    readonly result: CliRunResult;
}

export class SmokeWorkspace {
    static async create(options: WorkspaceOptions = {}): Promise<SmokeWorkspace> {
        if (options.parentDir) {
            // The tmp library only accepts `dir` inside the OS temp root, so
            // repo-anchored workspaces create their directory directly and
            // clean it up with fs.remove.
            await fs.ensureDir(options.parentDir);
            const root = await mkdtemp(path.join(options.parentDir, options.name ?? defaultPrefix()));
            const workspace = new SmokeWorkspace({ path: root, cleanup: async () => removeWorkspaceDir(root) });
            await workspace.bootstrap(options.seedFiles ?? {});
            return workspace;
        }
        const tmp = await dir({ prefix: options.name ?? defaultPrefix(), unsafeCleanup: true });
        const workspace = new SmokeWorkspace(tmp);
        await workspace.bootstrap(options.seedFiles ?? {});
        return workspace;
    }

    private readonly releaseOwed = oweCleanup(() => this.dispose());

    private constructor(private readonly temporary: DirectoryResult) {}

    get root(): string {
        return this.temporary.path;
    }

    get tasksDir(): string {
        return path.join(this.root, '.tasks');
    }

    get env(): NodeJS.ProcessEnv {
        return {
            ...process.env,
            LOTAR_TEST_SILENT: '1',
            LOTAR_IGNORE_HOME_CONFIG: '1',
            // Fixture automation and agent profiles are the test's own (DEV-259).
            LOTAR_TRUST_ALL: '1',
            // Automation cooldown state (DEV-278) stays inside the workspace.
            LOTAR_AUTOMATION_STATE_DIR: path.join(this.root, '.automation-state'),
            // Push devices and the server's push key too (DEV-2515).
            LOTAR_PUSH_STATE_DIR: path.join(this.root, '.push-state'),
            // Agent job records and queue files too (DEV-380).
            LOTAR_AGENT_QUEUE_DIR: path.join(this.root, '.agent-queue'),
            // The memory gate (DEV-623) would hold jobs on a busy machine.
            LOTAR_MEMORY_READING: 'normal',
            // The disk gate (DEV-837) on a nearly full disk.
            LOTAR_DISK_FREE_GB: '1000',
            LOTAR_IGNORE_ENV_TASKS_DIR: '0',
            LOTAR_TEST_MODE: '0',
            LOTAR_TASKS_DIR: this.tasksDir,
            LOTAR_HOME: this.root,
        };
    }

    async bootstrap(seedFiles: Record<string, string>): Promise<void> {
        await fs.ensureDir(this.tasksDir);

        await Promise.all(
            Object.entries(seedFiles).map(async ([relative, contents]) => {
                const target = path.join(this.root, relative);
                await fs.ensureDir(path.dirname(target));
                await fs.writeFile(target, contents);
            }),
        );
    }

    async runLotar(args: readonly string[], options: LotarCommandOptions = {}) {
        if (process.env.SMOKE_DEBUG === '1') {
            const mergedEnv = {
                ...this.env,
                ...options.env,
            } as Record<string, string | undefined>;
            console.debug('[smoke] runLotar', {
                args,
                cwd: this.root,
                env: {
                    LOTAR_TASKS_DIR: mergedEnv.LOTAR_TASKS_DIR,
                    LOTAR_HOME: mergedEnv.LOTAR_HOME,
                    LOTAR_TEST_SILENT: mergedEnv.LOTAR_TEST_SILENT,
                },
            });
        }

        const cwd = options.cwd ?? this.root;
        return runLotar(args, {
            cwd,
            env: {
                ...this.env,
                ...options.env,
            },
            timeout: options.timeout,
            acceptExitCodes: options.acceptExitCodes,
        });
    }

    async runLotarIn(relativePath: string, args: readonly string[], options: LotarCommandOptions = {}) {
        const target = path.resolve(this.root, relativePath);
        return this.runLotar(args, {
            ...options,
            cwd: target,
        });
    }

    /**
     * Create a second or later project on purpose. `lotar add` starts only the
     * first project of a tasks folder and refuses any other unknown one.
     */
    private async ensureProject(name: string, options: LotarCommandOptions): Promise<void> {
        const entries = await fs.readdir(this.tasksDir, { withFileTypes: true });
        const folders = entries.filter((entry) => entry.isDirectory() && !/^[@.]/.test(entry.name));
        if (folders.length === 0) return;
        for (const folder of folders) {
            if (folder.name === name.toUpperCase()) return;
            const configPath = path.join(this.tasksDir, folder.name, 'config.yml');
            const config = (await fs.pathExists(configPath)) ? parse(await fs.readFile(configPath, 'utf8')) : null;
            if ((config?.project?.name ?? config?.['project.name']) === name) return;
        }
        await this.runLotar(['config', 'init', '--project', name], { env: options.env, cwd: options.cwd });
    }

    /** The project a `--project=X`, `--project X` or `-p X` argument names. */
    private static projectArgument(args: readonly string[]): string | undefined {
        const index = args.findIndex((arg) => /^(-p|--project)(=|$)/.test(arg));
        if (index < 0) return undefined;
        const arg = args[index]!;
        return arg.includes('=') ? arg.slice(arg.indexOf('=') + 1) : args[index + 1];
    }

    async addTask(title: string, options: AddTaskOptions = {}): Promise<CreatedTask> {
        const named = SmokeWorkspace.projectArgument(options.args ?? []);
        if (named) await this.ensureProject(named, options);

        const existingFiles = new Set(await this.listTaskFiles());

        const args: string[] = ['task', 'add', title];
        if (options.args?.length) {
            args.push(...options.args);
        }

        const result = await this.runLotar(args, options);
        if (process.env.SMOKE_DEBUG === '1') {
            console.debug('[smoke] workspace context', {
                root: this.root,
                tasksDir: this.tasksDir,
            });
        }
        const id = SmokeWorkspace.extractCreatedTaskId(result.stdout);
        const { project, sequence } = SmokeWorkspace.splitTaskId(id);
        const candidatePath = path.join(this.tasksDir, project, `${sequence}.yml`);

        // Strict ID/path correspondence: only the file derived from the
        // reported task ID is accepted. Any other new task file appearing
        // while the expected path is missing is a mismatch and fails fast
        // instead of being adopted.
        const fileTimeoutMs = options.fileTimeoutMs ?? 5_000;
        const deadline = Date.now() + fileTimeoutMs;
        while (!(await fs.pathExists(candidatePath))) {
            const nextFiles = await this.listTaskFiles();
            const unexpectedFiles = nextFiles.filter((file) => !existingFiles.has(file));
            if (unexpectedFiles.length > 0) {
                throw new Error(
                    `lotar reported task ${id} (expected ${candidatePath}) but only unexpected task file(s) appeared: ${unexpectedFiles.join(', ')}\nstdout:\n${result.stdout}\nstderr:\n${result.stderr}`,
                );
            }
            if (Date.now() >= deadline) {
                throw new Error(
                    `Expected task file ${candidatePath} for reported task ${id} was not created within ${fileTimeoutMs} ms\nstdout:\n${result.stdout}\nstderr:\n${result.stderr}`,
                );
            }
            await new Promise((resolve) => setTimeout(resolve, 50));
        }

        if (process.env.SMOKE_DEBUG === '1') {
            console.debug('[smoke] addTask resolved', { id, candidatePath });
        }

        return { id, project, sequence, filePath: candidatePath, result };
    }

    async readTaskYaml(taskId: string): Promise<string> {
        const filePath = this.getTaskFilePath(taskId);
        return fs.readFile(filePath, 'utf8');
    }

    getTaskFilePath(taskId: string): string {
        const { project, sequence } = SmokeWorkspace.splitTaskId(taskId);
        return path.join(this.tasksDir, project, `${sequence}.yml`);
    }

    async listTaskFiles(): Promise<string[]> {
        const entries = await fs.readdir(this.tasksDir);
        const files: string[] = [];

        for (const entry of entries) {
            const projectPath = path.join(this.tasksDir, entry);
            const stat = await fs.stat(projectPath);
            if (!stat.isDirectory()) {
                continue;
            }

            const candidates = await fs.readdir(projectPath);
            for (const candidate of candidates) {
                if (candidate.endsWith('.yml') && candidate !== 'config.yml') {
                    files.push(path.join(projectPath, candidate));
                }
            }
        }
        files.sort();
        return files;
    }

    async initGit(options: { name?: string; email?: string } = {}): Promise<void> {
        await initGitRepository(this.root, options);
    }

    async runGit(args: readonly string[], options: GitCommandOptions = {}) {
        if (process.env.SMOKE_DEBUG === '1') {
            console.debug('[smoke] runGit', {
                args,
                cwd: this.root,
            });
        }
        return runGitCommand(this.root, args, options);
    }

    async commitAll(message: string, options: GitCommandOptions = {}) {
        await this.runGit(['add', '--all'], options);
        return this.runGit(['commit', '-m', message], options);
    }

    async write(relativePath: string, contents: string): Promise<void> {
        const target = path.join(this.root, relativePath);
        await fs.ensureDir(path.dirname(target));

        const tmpPath = `${target}.${process.pid}.${Date.now()}.tmp`;
        await fs.writeFile(tmpPath, contents);
        await fs.move(tmpPath, target, { overwrite: true });
    }

    async read(relativePath: string): Promise<string> {
        const target = path.join(this.root, relativePath);
        return fs.readFile(target, 'utf8');
    }

    async remove(relativePath: string): Promise<void> {
        const target = path.join(this.root, relativePath);
        await fs.remove(target);
    }

    async dispose(): Promise<void> {
        // Not tmp-promise's cleanup: it deletes once, and Windows keeps a
        // directory locked briefly after a child process that used it (for
        // example a wait:false automation run) exits (DEV-168).
        this.releaseOwed();
        await removeWorkspaceDir(this.temporary.path);
    }

    private static extractCreatedTaskId(stdout: string): string {
        const match = stdout.match(/Created task:\s*([A-Z0-9_-]+)/i);
        if (!match || !match[1]) {
            throw new Error(`Unable to parse task identifier from CLI output:\n${stdout}`);
        }
        return match[1].trim();
    }

    private static splitTaskId(taskId: string): { project: string; sequence: string } {
        const trimmed = taskId.trim();
        const lastDash = trimmed.lastIndexOf('-');
        if (lastDash <= 0 || lastDash === trimmed.length - 1) {
            throw new Error(`Unexpected task identifier format: ${taskId}`);
        }
        const project = trimmed.slice(0, lastDash);
        const sequence = trimmed.slice(lastDash + 1);
        return { project, sequence };
    }
}

/// Names the spec that creates the workspace, so the temp guard's report of a
/// left-over folder points at it (DEV-1286).
function defaultPrefix(): string {
    const spec = path.basename(expect.getState().testPath ?? '').replace(/\.smoke\.spec\.ts$|\.[cm]?[jt]s$/, '');
    return spec ? `lotar-smoke-${spec}-` : 'lotar-smoke-';
}

/**
 * Remove a workspace directory, retrying the transient EBUSY/EPERM/ENOTEMPTY
 * errors Windows reports while a just-exited process still holds a handle.
 * Node backs off linearly (100ms, 200ms, ...), so ten retries wait up to
 * about 5.5s before the error is reported.
 */
export async function removeWorkspaceDir(dir: string): Promise<void> {
    await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
