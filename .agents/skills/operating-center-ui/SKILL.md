---
name: operating-center-ui
description: Use when building, styling, or updating React/TypeScript/Vite/Tailwind views inside `ui/` (ProtoGen Operating Center, localhost browser first).
---

# Operating Center UI

## When to Trigger
- Creating or editing React components, hooks, stores, API clients, or pages under `ui/`

## Mandatory UI & Code Checklist
1. **Strict TypeScript:**
   - Zero `any`, zero `@ts-nocheck`, zero unguarded casts on API payloads.
   - Keep numeric financial values parsed consistently from exact string decimals returned by `pg-server` (never silently corrupt precision).
2. **Exact Instrument Formatting:**
   - Metals (`XAUUSD`, `XAGUSD`): **2 decimal places** (e.g., `2645.30`).
   - JPY pairs (`USDJPY`, `EURJPY`, `GBPJPY`): **3 decimal places** (e.g., `154.215`).
   - Standard FX pairs (`EURUSD`, `GBPUSD`, `USDCAD`, `AUDUSD`, `USDCHF`, `EURGBP`, `AUDNZD`): **5 decimal places** (e.g., `1.08425`).
   - Lots: **2 decimal places** (or exact broker `volume_step` precision); currency USD: **2 decimal places**.
3. **Operator-First UX (Localhost Browser First):**
   - Keep architecture decoupled from Tauri APIs so browser works standalone and an optional Tauri v2 shell can wrap it in Phase 3.
   - Use clear traffic-light escalation for compliance gates (`SAFE`, `CAUTION`, `LOCKED/HALT`, `BREACH`).
   - Always display `actual_risk_usd` derived from floored `lot_size` (show `$0.00` + skip reason when `lot_size == 0`).
   - Keyboard-friendly navigation and explicit confirmation dialogs for kill switches or manual actions.
4. **Build & Quality Gate:**
   - `npm run lint && npm run build` passes with zero errors.
   - Keep components focused and reusable; avoid cluttered dashboard chrome that hides actionable risk signals.
