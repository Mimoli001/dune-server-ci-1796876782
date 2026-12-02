# Read-only AI assistant sandbox

OpenCode runs here only for administrator chat. There is no self-healing worker, incident executor, shell, edit, external-directory, web, subagent or Code Mode permission. Sanitized context is supplied through standard input. The model returns plain text and cannot change the panel, Xray, tunnels, users or workflows.

The local `AI_WORKDIR` default is `ai-sandbox`; production uses `/app/ai-sandbox`. If overriding it, use a directory containing the same deny policies. Do not place provider backups or credentials here.

The production image retains this project policy and installs an identical read-only managed policy at `/etc/opencode/opencode.jsonc`, which has higher precedence under OpenCode V2. Production Compose does not start a 9router service; 9router-backed models require a separately configured external gateway. The assistant remains disabled unless explicitly enabled.
