// Types of what the TypeScript Vitest configs import from check-lock.mjs (DEV-1223).

/** lotar's own repository config, whose `agent.merge.check_cores` sets the share of its full runs. */
export const REPO_CONFIG: string;

/** The share of the check lock `config`'s `agent.merge.check_cores` sets, at most the budget; undefined without one. */
export function checkCoresSetting(config?: string, budget?: number): number | undefined;
