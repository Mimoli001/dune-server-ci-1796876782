# Read-only administrator assistant

The administrator chat in web and Telegram is optional and disabled by default. It answers questions using a small sanitized context. It has no self-healing worker, incident executor, shell, approval action, run handoff, automatic checkpoint or infrastructure authority.

## Setup

1. Rotate any credentials exposed in the historical 9router backup. The backup is outside Git and is never included in prompts.
2. Configure provider state in a protected persistent volume using the supported pinned 9router CLI procedure.
3. Select working model IDs and set only `AI_MODEL_9ROUTER_1..3` and `AI_MODEL_OPENCODE_FREE_1..2`.
4. Set `AI_WORKDIR` to a directory with the same deny policies as `ai-sandbox/`.
5. Validate sanitized test questions in staging, then set `AI_ASSISTANT_ENABLED=true`.

OpenCode is invoked with `opencode run --standalone --model ...`, without `--auto`. A hard policy denies every tool action, backend secrets are removed from the child environment, output is bounded and at most two provider processes run concurrently. Responses are limited to 20,000 characters, rate-limited per administrator and split safely for Telegram. Messages containing obvious credential material are rejected before storage or provider invocation.

## Disable

Set `AI_ASSISTANT_ENABLED=false` and restart only the backend. User identities, UUIDs, subscriptions, Direct, Tunnel, quotas and all non-AI features remain independent of provider availability.
