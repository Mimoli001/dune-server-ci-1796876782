# Read-only administrator assistant

The administrator chat in web and Telegram is optional and disabled by default. It answers questions using a small sanitized context. It has no self-healing worker, incident executor, shell, approval action, run handoff, automatic checkpoint or infrastructure authority.

## Setup

1. Rotate any credentials exposed in the historical 9router backup. The backup is outside Git and is never included in prompts.
2. Configure provider state in a protected persistent volume using the supported pinned CLI procedure. For 9router-backed models, an administrator-provided **external gateway** is required. The backend image installs the CLI for setup, but production Compose does not start 9router or any other provider gateway.
3. Select working model IDs and set only `AI_MODEL_9ROUTER_1..3` and `AI_MODEL_OPENCODE_FREE_1..2`.
4. Keep `AI_WORKDIR` at its local default, `ai-sandbox`, or set it to another directory containing the same deny policies. Production sets it to `/app/ai-sandbox`.
5. Validate sanitized test questions in staging, then explicitly set `AI_ASSISTANT_ENABLED=true`. It remains `false` by default, including when model IDs or an external gateway are configured.

OpenCode is invoked with `opencode run --standalone --model ...`, without `--auto`. The prompt is written to the child's standard input rather than exposed in its argument list. Standard input, standard output and standard error are handled concurrently under one timeout, with bounded memory and at most two provider processes. Backend secrets are removed from the child environment.

The existing deny-all project policy is retained in `ai-sandbox/opencode.jsonc`. It also denies MCP servers, skills, third-party plugins, web search and new integration connections so global configuration cannot re-enable those paths. The production image installs the same file read-only at `/etc/opencode/opencode.jsonc`. Under OpenCode V2, this Linux system configuration is managed machine-wide configuration whose policies have higher precedence than global and project configuration.

Provider standard error is drained only to prevent pipe deadlocks; it is discarded and never included in returned or logged provider-exit errors. OpenCode standard output is capped at 80,000 bytes. A returned response must be non-empty and is limited to **20,000 Unicode characters and 80,000 UTF-8 bytes**, then trimmed and split safely for Telegram. Messages containing obvious credential material are rejected before storage or provider invocation. These checks do not replace staging tests with the selected external providers.

## Disable

Set `AI_ASSISTANT_ENABLED=false` and restart only the backend. User identities, UUIDs, subscriptions, Direct, Tunnel, quotas and all non-AI features remain independent of provider availability.
