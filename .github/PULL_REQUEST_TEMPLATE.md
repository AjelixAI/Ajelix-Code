## Summary
- What does this PR change and why?

## Verification
- [ ] `cargo check --workspace --bins` passes with 0 warnings
- [ ] `cargo test --workspace` passes
- [ ] `npm test` passes
- [ ] `npm run build` passes

## Security & Privacy Check
- [ ] No hardcoded credentials, API keys, or personal paths
- [ ] Secrets remain in OS keyring (`com.ajelix.desktop`), never written to JSON files
- [ ] Workspace path confinement is preserved
