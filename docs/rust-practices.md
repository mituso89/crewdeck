# Rust practices

These are the standing rules for all Rust code in crewdeck.
They are adapted from the Apollo GraphQL [Rust Best Practices](https://github.com/apollographql/rust-best-practices) handbook and its [rules file](https://github.com/apollographql/rust-best-practices/blob/main/.codex/rules/rust_programming.md) (Apache-2.0).
That guide is the source; this page restates the parts that apply to crewdeck in our own words, with crewdeck examples.
Read the guide for the longer reasoning behind each rule.

"Shipping code" below means every non-test target: library code, binaries, and `xtask`.
"Test code" means `#[test]` functions, `#[cfg(test)]` modules, and integration test crates under `tests/`.

## Rules

### 1. Borrow by default

Take `&T`, `&str` or `&[T]` unless the function really needs to own the value.
Take ownership only when the value is stored, moved into a task or thread, or returned.
Do not clone just to call a function that could borrow.

```rust
fn check_required(what: &str, value: &str) -> Result<()>
```

The store validates decision option ids through this borrowed check instead of cloning each id into `required(what, String)`.

### 2. Copy and value semantics on purpose

Pass small `Copy` types such as `TaskId`, `TaskState` and `AgentKind` by value, not by reference.
Pass large or heap-backed values by reference.
Do not derive `Copy` on types that hold heap data or are large.

### 3. Option and Result flow

Use `?` to pass errors up.
Use `let ... else` for an expected early exit, and `if let ... else` when both branches do real work.
Do not call `unwrap` or `expect` in shipping code; return a `Result` with a useful error instead.
Do not silently drop an error: either handle it on purpose or keep its cause in the error you return.

```rust
let ahead_of_base = ahead_text.parse::<usize>().map_err(|e| {
    Error::MalformedOutput(format!("invalid ahead count `{ahead_text}`: {e}"))
})?;
```

A poisoned `std::sync` lock (`Mutex` or `RwLock`) is recovered with `unwrap_or_else(PoisonError::into_inner)`, as the git, MCP and ACP crates do, because the data behind those locks has no invariant a panic can break.
Fire-and-forget sends on channels whose receiver may be gone are deliberate and stay `let _ = ...`.

### 4. No eager allocation

Use the `_else` forms (`unwrap_or_else`, `ok_or_else`, `map_or_else`) when the fallback allocates or calls a function.
Allocate only on the path that needs it.

```rust
Error::SignInRequired {
    message: error.message,
    auth_methods: auth_methods.to_vec(),
}
```

The ACP runtime passes auth methods as a slice and copies them only when it builds a sign-in error.

### 5. Iterators and loops

Use iterator chains for pure transformations, one step per line once they grow.
Use a `for` loop when the body needs `break`, `continue`, `return`, `?`, `.await` or other side effects.
Collect a list of spawned tasks before awaiting them when they must run in parallel; that `collect` is not needless.

### 6. Imports and module style

Group `use` lines in three blocks: `std`, then external and workspace crates, then `crate::` and `super::`.
rustfmt sorts inside each block.
The guide puts workspace crates in a block of their own; crewdeck keeps them with external crates because stable rustfmt cannot enforce the split.
Keep side effects at the edges (store writer, git process, ACP connection) and keep transforms pure.

### 7. Clippy first, no blanket allows

The workspace lints in `Cargo.toml` are the baseline, and CI runs clippy with `-D warnings`.
Fix the code rather than silencing a lint.
When a lint really does not fit, put `#[expect(lint, reason = "...")]` on the smallest item that needs it.
`#[allow]` is denied, and so is any suppression without a reason.
`#[expect]` warns when the lint stops firing, so stale suppressions get removed.

### 8. Measure before optimizing

Do not change code for speed on a hunch.
Back any performance claim with a release build measurement, a profile, or a benchmark, and put the numbers in the PR.

### 9. Error types

Library crates define typed errors with `thiserror`, one `Error` enum per crate, with variants that carry the context a caller needs.
Binaries may use `anyhow` for convenience; `xtask` uses plain `String` errors, which is fine for a dev tool.
Convert between error types explicitly at crate boundaries, as `crewdeck-mcp` does with `Error::Store(#[from] crewdeck_store::Error)`.

### 10. Tests

Each test checks one behavior.
Name tests as sentences that state that behavior, for example `creates_a_marked_worktree_on_a_task_branch_from_the_base`.
Cover behavior with integration tests in `tests/` and keep unit tests next to the code for pure logic.

### 11. Static dispatch by default

Use generics and `impl Trait` when the concrete types are known, as `AgentRuntime` does with its associated `Session` type.
Use `dyn Trait` only for real runtime polymorphism, such as `Arc<dyn PermissionHandler>` supplied by the caller.
Box only at the boundary that needs it.

### 12. Type-state only when it pays

Use the type-state pattern when it turns an illegal state into a compile error at an API boundary.
Prefer a plain enum with a runtime check, like `TaskState::can_transition_to`, when that is clearer.

### 13. References over pointers

Prefer plain references.
Use `Rc` or `Arc` only when ownership is really shared, and `Arc` only when it crosses tasks or threads.
Clone an `Arc` with `Arc::clone(&value)` so a cheap pointer copy never looks like a deep clone.
Reach for `Cell` or `RefCell` only when the borrow rules truly have to bend.

### 14. Explicit code, named constants, no new panics

Prefer plain, explicit code over clever abstractions.
Give magic strings, keys and durations a named constant, like `META_TOTAL_ACU_COST` and `CLOSE_REQUEST_TIMEOUT` in the ACP runtime.
Do not add `panic!`, `unwrap`, `expect`, `todo!` or `unimplemented!` to shipping code.

## Not adopted

Doc comments and explanatory comments are not used in crewdeck, by owner decision; names, types and tests carry the meaning.

The guide's version-control workflow rule (jj status, never rewriting history) is about the guide's own repository and does not apply here.

## Lints

`Cargo.toml` sets these in `[workspace.lints]`, and every crate inherits them with `[lints] workspace = true`.
"deny" fails clippy on its own; "warn" also fails CI because clippy runs with `-D warnings`.

| Lint | Level | Why |
| --- | --- | --- |
| `rust::unsafe_code` | forbid | crewdeck has no `unsafe`. |
| `rust::unused_must_use` | deny | A dropped `Result` or future is a bug. |
| `rust::unused_qualifications` | warn | Once a name is imported, use the short path (rule 6). |
| `clippy::all` | warn | The default clippy set is the baseline (rule 7). |
| `clippy::allow_attributes` | deny | Suppress with `#[expect]`, which reports itself when stale (rule 7). |
| `clippy::allow_attributes_without_reason` | deny | Every suppression says why (rule 7). |
| `clippy::dbg_macro` | deny | Debug prints must not ship. |
| `clippy::expect_used` | deny | No `expect` in shipping code (rules 3 and 14). |
| `clippy::unwrap_used` | deny | No `unwrap` in shipping code (rules 3 and 14). |
| `clippy::panic` | deny | No new panic paths in shipping code (rule 14). |
| `clippy::todo` | deny | No unfinished stubs in shipping code (rule 14). |
| `clippy::unimplemented` | deny | No unfinished stubs in shipping code (rule 14). |
| `clippy::clone_on_ref_ptr` | warn | Write `Arc::clone(&x)` so pointer copies stand out (rule 13). |
| `clippy::implicit_clone` | warn | Spell a copy of an owned value as `.clone()`, not `.to_owned()` (rule 1). |
| `clippy::redundant_clone` | warn | Drop clones of values that are not used again (rule 1). |
| `clippy::needless_pass_by_value` | warn | Borrow when the function does not consume the value (rule 1). |
| `clippy::large_types_passed_by_value` | warn | Pass large values by reference (rule 2). |
| `clippy::trivially_copy_pass_by_ref` | warn | Pass small `Copy` values by value (rule 2). |
| `clippy::or_fun_call` | warn | Build fallbacks lazily with the `_else` forms (rule 4). |
| `clippy::map_err_ignore` | warn | Keep the cause when mapping an error (rule 3). |

`needless_collect` is left out on purpose: it fires on the collect-then-await pattern that spawns tasks in parallel, and following it would serialize them.

### Tests and the panic lints

`clippy.toml` sets `allow-unwrap-in-tests`, `allow-expect-in-tests`, `allow-panic-in-tests` and `allow-dbg-in-tests`.
They cover `#[test]` functions and `#[cfg(test)]` modules.
Helper functions in an integration test crate are not covered, so each such crate that needs it opens with one crate-level `#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]` listing exactly the lints it uses.
The scripted fake ACP agent is a test fixture binary but follows the shipping-code rules: `main` returns a `Result` instead of panicking.
