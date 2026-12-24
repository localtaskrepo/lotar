# LoTaR Help Index

Centralized documentation topics for quick navigation.

- Getting Started: [Installation](./install.md) · [CLI Tour](./cli-tour.md) · [Main Overview](./main.md)
- Precedence & Resolution: [Configuration, Identity, and Paths](./precedence.md)
- Configuration: [Config Command](./config.md)
	- Tip: Use `lotar config normalize` to rewrite configs into canonical nested YAML
	- Templates: [Templates Guide](./templates.md)
- Tasks: [Add](./add.md) · [List](./list.md) · [Status](./status.md) · [Priority](./priority.md) · [Assignee](./assignee.md) · [Due Date](./due-date.md) · [Effort](./effort.md) · [Comment](./comment.md) · [History/Diff/At](./history.md) · [Changelog](./changelog.md)
- Source & Git: [Scan](./scan.md) · [Verify](./verify.md) · [Stats](./stats.md) · [Git Hooks](./git.md)
- Sync (beta): [Jira and GitHub Sync](./sync.md)
- Sprints: [Sprint Workflows](./sprints.md)
- Releases: [Releases](./releases.md)
- MCP: [MCP Server](./mcp.md)
- Agents: [Agent Jobs](./agent.md) · [Agent Skills and Template](./agent-skills.md) · [Usage limits](./usage.md)
- Automation: [Automation Rules](./automation.md) · [Trust](./trust.md)
- Serve/API: [Serve](./serve.md) · [Docker](../docker.md)
- Web UI Personalization: [Preferences](./preferences.md)

OpenAPI spec: docs/openapi.json

Reference Guides
- [Identity & Users](./identity.md)
- [Configuration Reference](./config-reference.md)
- [Templates Guide](./templates.md)
- [Environment Variables](./environment.md)
- [Task Model](./task-model.md)
- [Error Model](./errors.md)
- [SSE Events](./sse.md)
- [MCP Tools](./mcp-tools.md)
- [API Quick Reference](./api-quick-reference.md)
- [Task Command Group](./task.md)
- [Who Am I](./whoami.md)
- [Shell Completions](./completions.md)
- [Agent Instructions Template](./agent-instructions.md)

In the terminal, `lotar help topics` lists every page and `lotar help <topic>` shows one. `lotar <command> -h` lists a command's options, one line each, and `lotar <command> --help` adds its whole page. `lotar <command> <subcommand> --help` shows only that subcommand's options.
