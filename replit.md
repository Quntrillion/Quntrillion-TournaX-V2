# Workspace

## Overview

pnpm workspace monorepo using TypeScript. Each package manages its own dependencies.

## Stack

- **Monorepo tool**: pnpm workspaces
- **Node.js version**: 24
- **Package manager**: pnpm
- **TypeScript version**: 5.9
- **API framework**: Express 5
- **Database**: PostgreSQL + Drizzle ORM
- **Validation**: Zod (`zod/v4`), `drizzle-zod`
- **API codegen**: Orval (from OpenAPI spec)
- **Build**: esbuild (CJS bundle)

## Key Commands

- `pnpm run typecheck` — full typecheck across all packages
- `pnpm run build` — typecheck + build all packages
- `pnpm --filter @workspace/api-spec run codegen` — regenerate API hooks and Zod schemas from OpenAPI spec
- `pnpm --filter @workspace/db run push` — push DB schema changes (dev only)
- `pnpm --filter @workspace/api-server run dev` — run API server locally

See the `pnpm-workspace` skill for workspace structure, TypeScript setup, and package details.

## Rust Backend (`artifacts/api-server/rust/`)

A complete Axum-based Rust API server that mirrors all TypeScript route behaviour. Built with:
- **Framework**: Axum 0.7 + Tokio
- **Database**: SQLx 0.7 (non-macro `sqlx::query` to avoid offline cache requirement)
- **Auth**: JWT (`jsonwebtoken`) via `AuthUser` / `AdminUser` extractors in `auth_middleware.rs`
- **Realtime**: Socket.IO (`socketioxide`) — emits via `AppState::emit_to_user(user_id, event, data)`
- **Storage**: Replit Object Storage (falls back to base64 data URL / `/tmp`)
- **Password hashing**: bcrypt

### Route files (all fully implemented)
| File | Endpoints |
|------|-----------|
| `routes/users.rs` | User CRUD, profiles, follow/unfollow, squad, DMs, message-requests, esports-stats, H2H, LFT, notifications, reactions, complaints |
| `routes/groups.rs` | Group CRUD, messages (emits to all members), join-requests, reactions, discover, by-host |
| `routes/admin.rs` | Dashboard, player/host management, ban/verify, balance, withdrawals, broadcast, earnings analytics |
| `routes/storage.rs` | Multipart upload, presigned URL request, object serve |

### Build note
`cargo` is not in the shell PATH in the Replit NixOS environment.
Compile via a Replit workflow or by adding cargo to PATH via nix-shell.
All SQL uses `sqlx::query` (not `sqlx::query!`) to avoid needing a `.sqlx/` offline cache at compile time.
