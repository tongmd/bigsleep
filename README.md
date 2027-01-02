# BigSleep

BigSleep periodically reads a sample of your recent requests and adjusts the components you register. Each component declares a few settings and their allowed values. For example, a delivery component can favor an end-to-end check in the actual client. A project-specific component can keep that preference local to one product.

Fast recall stays local. The prompt hook matches the current request against approved component descriptions, returns relevant hints and exits. It never calls a model or writes the prompt to disk. Explicit user instructions and host permissions take priority.

## Set up

Requires Rust 1.85 or later, a signed-in Codex CLI with support for ephemeral structured output, and macOS or Linux. The supplied scheduler targets macOS. Other schedulers can invoke `bigsleep run --scheduled`.

```sh
cargo install --locked --path crates/bigsleep --root "$HOME/.local"
export PATH="$HOME/.local/bin:$PATH"
bigsleep init
bigsleep register --defaults
bigsleep install --targets codex,claude --hooks --dry-run
bigsleep install --targets codex,claude --hooks
```

Review the new command in the host's hook settings. Existing hooks are preserved. Restart the client if it caches MCP servers or skills. The default private workspace is `~/.bigsleep/workspace`. Use `--workspace` or `BIGSLEEP_WORKSPACE` to isolate profiles. The scheduler uses the default workspace.

## Choose sources and run

Enabling a source authorizes sending sampled user messages from that source to the model under your existing Codex login. The local filter skips known sensitive patterns, tool messages, pasted blocks and automated turns. It cannot identify every secret or personal detail. Only enable sources appropriate for that account. The prompt includes component manifests and current settings. Keep credentials out of both.

```sh
bigsleep enable codex claude
bigsleep run --dry-run
bigsleep run
python3 scripts/schedule.py install --time 03:30
python3 scripts/schedule.py status
bigsleep status
bigsleep log
```

Each run considers up to 240 filtered inputs across the last 14 days. It uses the local input indexes and bounded transcript reads. The sample balances active threads. Only fresh evidence can trigger a change. With no new input, it skips inference. A preview still calls the model but leaves the cursor and settings unchanged. Use `--reassess` to re-evaluate the sample after registering a new component.

The analyst chooses the highest-priority visible Astra model in the local catalog that supports ultra reasoning, falling back to the model ID `gpt-6.3-astra` if the catalog is missing. Override with `--model`. The CLI runs without user configuration, hooks, shell tools, plugins or subagents. Each call has a five-minute deadline. A failed call leaves active settings and the cursor unchanged.

Changes require two distinct supporting messages from different conversations or at least 30 minutes apart. A fresh model call checks the proposed fields without seeing the proposed answers. Both must choose the same allowed value. This checks agreement, not user satisfaction. Later runs look for relevant feedback after the change. Silence is inconclusive.

## Register a component

A component can read its own configuration with `bigsleep get editor` or the MCP tool `bigsleep_get`. The example below lets an editor choose how to display changes. Save it as `editor.json`.

```json
{
  "id": "editor",
  "description": "How to present document edits",
  "fields": {
    "preview": {
      "default": "summary",
      "options": {
        "summary": "Show a summary.",
        "diff": "Show edits side by side."
      }
    }
  }
}
```

```sh
bigsleep register editor.json
bigsleep get editor
bigsleep pause editor
bigsleep resume editor
bigsleep unregister editor
```

The consuming app reads the returned options when it needs them. No third-party code or arbitrary files are rewritten. To supply agent hints, set `"hook": true` in a trusted manifest. The hook emits only the text of non-default choices. Limit matching with `keywords` or a `project` name. A project must be mentioned in the evidence thread and either mentioned in the prompt or present in the working directory path. Use a short, distinctive lowercase identifier. See [delivery](components/delivery.json), [conversation](components/conversation.json) and [research](components/research.json).

One process holds the analysis lock. Registry updates use a separate single-writer lock, compare the current version and atomically replace a private snapshot. Readers do not wait for inference. The log stores counts, selected options, opaque evidence IDs and revisions. BigSleep does not keep another copy of the messages.

## Component lifecycle

Each periodic analysis can propose one split or merge. It needs at least three distinct filtered messages spanning different conversations or at least 30 minutes. A second pass must independently select the same operation. There is a 30-day cooldown for the affected components. Settings updates to the same component take precedence.

A split transfers fields, current values and the original trigger scope to a new component. A merge requires matching projects, keywords and hook behavior. Incompatible fields block the merge. The original names still resolve through `get` while the referenced fields are active. The model cannot invent field definitions, hint text or commands.

```sh
bigsleep split delivery --field report --into reports
bigsleep merge delivery reports
bigsleep maintain --dry-run
bigsleep archive delivery
bigsleep restore delivery
bigsleep pin delivery
bigsleep unpin delivery
```

The daily job checks inactivity locally even when no new conversations are available. A component becomes eligible after 90 days without a successful settings read or a hint actually returned by the hook. Registration, option changes, structural changes, restoration and resuming tracking give a fresh grace period. A status check does not count as use. The activity file holds component IDs and timestamps only. Existing registrations start their observation window on first maintenance.

Archived components retain their manifests and values but stop participating in inference and prompt hints. Pin low-frequency components to protect them from structural changes and automatic archiving. A pause also freezes option changes. The audit log includes structural revisions and their evidence IDs.

## Control and recovery

- `bigsleep log` shows recent analyses, reviewed options and revisions.
- `bigsleep undo ID` reverses a component revision. Undo newer overlapping changes first. Reverting a setting pauses updates, and reverting an automatic reorganization pins the restored components.
- `bigsleep pause ID` freezes a component while keeping the current settings. `bigsleep unregister ID` stops serving it.
- `bigsleep disable` stops future collection. `python3 scripts/schedule.py remove` unloads the macOS schedule.

## Integrations and tests

`bigsleep install --targets all --dry-run` previews each host integration. Codex and Claude Code support the optional prompt hook. Cursor and OpenCode can read settings through MCP, Antigravity can use the installed skill, and [DeepSeek Harness](plugins/dsh/usage.txt) has a native plugin. For other hosts, run `bigsleep mcp` over stdio.

The separate [manual evaluation workflow](references/protocol.txt) supports larger harness edits. It uses an isolated redb workspace, independent held-out evaluations and hash-bound rollback. The periodic worker never promotes a full harness, writes inferred preferences to Seedmem, or grants tool permissions. The Python package implements only the manual workflow. Use the Rust binary for periodic memory.

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
python3 scripts/check_components.py target/release/bigsleep
python3 scripts/check_lifecycle.py target/release/bigsleep
python3 scripts/smoke_mcp.py target/release/bigsleep
target/release/bigsleep bench-concurrency
python3 -m unittest discover -s tests
(cd plugins/dsh && npm test)
```

The component test uses an isolated home and a model double. It checks parallel triggers, scope, filtered input, preview, rollback and removal. The concurrency benchmark measures the manual workspace engine. Neither measures improvements in user experience.
