# Preferences (Web UI internals)

This page documents how the SPA stores per-user settings so you can reason about migrations or automation. End-user instructions live in `docs/help/preferences.md`.

## Components & files

| Area | Source files | Notes |
| --- | --- | --- |
| Preferences view | `view/pages/Preferences.vue` | Render logic + forms. Emits events that call utility composables. |
| Theme + accent | `view/utils/theme.ts` | Normalizes OS theme detection, updates `<meta name="theme-color">`, clamps accent hex strings, and writes to storage. |
| Table layout state | `view/composables/useColumns.ts`, `view/composables/useTaskTableState.ts` | Persist per-project columns, column order and sorting under prefixed keys. |
| Filter helpers | `view/components/FilterBar.vue`, `view/utils/preferences.ts` | Keeps each page's last filter in `localStorage` (or one shared filter when filters are shared across pages). |

All actions are browser-scoped; nothing in this flow touches `.tasks` or config files.

## Storage keys

| Key | Scope | Purpose | Managed in |
| --- | --- | --- | --- |
| `lotar.theme` | `localStorage` | `light`, `dark`, or `system`. Updates happen through `storeThemePreference` in `theme.ts`. |
| `lotar.accent` | `localStorage` | Custom hex color. Read and written by `readAccentPreference`/`storeAccentPreference` in `theme.ts`. |
| `lotar.taskTable.columns::<PROJECT>` (and `lotar.taskTable.columnOrder::<PROJECT>`) | `localStorage` | Column order per project. Reset button iterates through keys with that prefix. |
| `lotar.taskTable.sort::<PROJECT>` | `localStorage` | Sort descriptor per project. |
| `lotar.tasks.filter` (and `lotar.<page>.filter`, `lotar.shared.filter`) | `localStorage` | Last filter per page; cleared by the reset. |
| `lotar.preferences.tasks.pageSize` | `localStorage` | Default Tasks list page size (25/50/100/200). |

When `localStorage`/`sessionStorage` are unavailable (private mode, CSP), the UI falls back to defaults silently; the safe accessors are in `view/utils/storage.ts`.

## Reset operations

- **Theme reset** – toggling "System" rewires the reactive store and removes `lotar.theme`, allowing OS changes to flow through.
- **Accent reset** – clears `lotar.accent` and flips the toggle so computed CSS variables fall back to theme defaults.
- **Table reset** – `resetTables()` in `Preferences.vue` collects the `localStorage` keys starting with `lotar.taskTable.columns`, `lotar.taskTable.sort` or `lotar.taskTable.columnOrder` (and the board/sprint layout keys), then deletes them.
- **Filter reset** – `clearSavedFilters()` removes every page's saved filter and the shared filter from `localStorage` (and `sessionStorage`, for older builds).

## CLI/server considerations

`lotar serve` in `crates/lotar-lib/src/cli/handlers/serve_handler.rs` merely hosts the built assets and REST API; it does not persist preference changes. The browser always talks to `localStorage`/`sessionStorage` directly, so there is no API surface to migrate.

When introducing a new preference:

1. Define a descriptive storage key (re-use the `lotar.<feature>` namespace).
2. Update `Preferences.vue` and any related composables.
3. Document the key in the table above so future maintainers know where it lives.
4. Consider whether automated resets or migrations are needed when the data shape changes; if so, add guards during initialization.
