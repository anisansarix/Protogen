---
name: rust-quant-tdd
description: Use when writing or modifying Rust crates in the ProtoGen workspace, especially `pg-core`, `pg-compliance`, `pg-risk`, `pg-strategy`, and `pg-backtest`.
---

# Rust Quant TDD

## When to Trigger
- Implementing any new domain type, formula, rule gate, sizing calculation, or simulator logic in Rust
- Refactoring existing Rust workspace crates

## Mandatory Engineering Checklist
1. **Tests First (Red -> Green -> Refactor):**
   - Write failing unit tests covering happy path, boundary conditions, zero/negative values, and error paths BEFORE implementation.
   - Add `proptest` property tests for core mathematical invariants:
     - Floor lot sizing never exceeds target risk USD and is always an exact multiple of `volume_step` (or `0`).
     - Trailing DD floor is monotonically non-decreasing and locks permanently at `initial_balance`.
     - Net currency exposure sums consistently with individual leg decompositions and is sign-symmetric under direction flip.
     - Daily profit lock never allows best-day share to exceed `max_day_share_pct` at target profit.
2. **Exact Arithmetic:**
   - Use `rust_decimal::Decimal` for all prices, lots, PnL, balances, spreads, commissions, swaps, and percentages.
   - Never use `f32`/`f64` in financial calculations.
   - Use checked arithmetic (`checked_add`, `checked_sub`, `checked_mul`, `checked_div`) and explicit rounding strategies (`ToZero`/floor for lots).
3. **Zero Panic Policy:**
   - No `unwrap()`, `expect()`, or `panic!()` in production library code paths.
   - Define typed errors with `thiserror::Error` and propagate with `?`.
4. **Clean Workspace Gate:**
   - Keep modules cohesive (<400 lines typical).
   - Once toolchain is active, always verify:
     - `cargo fmt --check`
     - `cargo clippy --workspace --all-targets -- -D warnings`
     - `cargo test --workspace`
