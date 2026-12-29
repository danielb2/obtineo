# Agent rules

- Before handing off any work, make sure the project actually runs. Do not hand off with build errors or unverified changes.
- For this repository, verify with `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`, and a `cargo run` launch smoke test.
- Use the `hindsight` MCP server for memory: call `retain` after significant decisions, `recall` before starting work, and `reflect` when asked about past context.
- Never commit code unless the user explicitly asks for a commit in the current message; this rule always applies from Heron onward.
