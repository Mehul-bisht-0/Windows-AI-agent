# 08 — Cloud backend (`web/`, `services/`, `workers/`)

License: **BUSL-1.1**. Deployed as the Vercel project `manaflow/cmux` (only `main` auto-deploys, region `pdx1`).
One Next.js app serves the **marketing site + docs**, the **dashboard**, **Stack Auth handlers**, and the **Cloud API**.

## Stack

| Concern | Tech |
|---|---|
| Framework | Next.js 16.4 (App Router), React 19.2, next-intl, Tailwind 4 |
| Business logic | **Effect** 3.x (`effect`, `@effect/sql-pg`, workflows) — routes stay thin, logic lives in `services/` |
| DB | PostgreSQL (PlanetScale in prod) via **Drizzle** 1.0 beta; ClickHouse for coderouter usage ledger |
| Typed API | **oRPC** (`web/orpc/`, zod schemas) served at `app/api/rpc/[[...rest]]`; generated `openapi/openapi.json` |
| Dashboard | TanStack Router + Query SPA in `web/dashboard-app/` (Next serves only the shell; no raw `fetch`) |
| Auth | **Stack Auth** (packaged as `@hexclave/*`) |
| Billing | **Stripe** + Apple App Store Server library (iOS IAP) |
| Cloud VMs | **Freestyle** provider SDK |
| Obs | Sentry, PostHog, OpenTelemetry (`@vercel/otel`, to Axiom) |
| Other | AWS KMS/S3, Resend (email), Vercel firewall |
| Tests | `bun test` (641 files in `web/tests`), Playwright e2e (`web/e2e`) |

## Route map (`web/app/`)

```
app/
├── [locale]/
│   ├── (landing)/        marketing: download, pricing, blog, compare, enterprise, ios, tui, linux, windows…
│   │   └── docs/         product docs: getting-started, api, ssh, browser-automation, notifications, tui, cloud, vault…
│   ├── (legal)/  join/
│   └── dashboard/[[...path]]   → mounts TanStack SPA
├── api/                  45 API families (below)
├── v1/                   OpenAI/Anthropic-compatible model endpoints (coderouter data plane: codex, messages, models, responses)
├── cloud/ vm/desktop coderouter/ tui/ billing/ authorize/ handler/ (Stack) …
└── env.ts                t3-env schema of every secret
```

### Main API families (`app/api/`)

| Family | What it does |
|---|---|
| `vm/` | Cloud VM CRUD + per-VM: exec, fs, fork, snapshot, pause/resume, resize, ssh/scp/attach endpoints, open-port, network, sessions, stats; plus tunnel, leases, firewall, domains, publications |
| `billing/`, `stripe/` | checkout, portal, plan, subscription, Apple IAP; Stripe webhook |
| `auth/`, `webhooks/stack` | email verification; Stack/Hexclave webhook mirror |
| `devices/`, `devices/iroh/*`, `device-tokens/`, `notifications/push/` | device registry, iroh pairing grants/relay tokens, APNs tokens & push send |
| `relay/` | managed relay token/allow/preferences |
| `coderouter/`, `subrouter/` | hosted model router (accounts, API keys, Claude/Codex/OpenCode proxies) |
| `teams/` | team invites/members |
| `mcp/` | cmux Cloud MCP server (OAuth) |
| `cron/` | ~18 scheduled jobs: vm-reconcile, vm-health, vm-idle-pause, vm-reaper, billing-reconcile, apple-notifications… |
| misc | `agent-models` (model catalog for agent-chat), `client-config`, `feedback`, `hang-reports`, `download`, `whats-new`, `openapi.json`, `rpc` |

## `web/services/` domains

| Domain | Purpose |
|---|---|
| `vms/` | VM control plane: Effect workflows, `providerGateway.ts`, `drivers/` (Freestyle + mock), `images/manifest.json` (devbox image with TigerVNC/noVNC, Chrome, pinned agents), private network (WireGuard), idle-pause, reaper, health |
| `vm-publications/` | Publish VM ports on managed hostnames/custom domains with forward-auth |
| `billing/` | Stripe + Apple IAP, plan tiers, team seats, reconcile |
| `auth/` | Stack token verification (local JWT → identity snapshot → live), Hexclave mirror |
| `apns/` | Push sender with **end-to-end encrypted payloads** |
| `iroh/`, `relay/` | Trust broker for Mac↔phone P2P: endpoint bindings, pair grants, relay tokens |
| `coderouter/`, `subrouter/` | Model routing, KMS-encrypted credentials, usage ledger |
| `teams/`, `admin/`, `account/` | Org management, audit log, deletion |
| `mcp/`, `vault/` | MCP gateway; agent transcript vault |
| `analytics/`, `observability/`, `hangReports/`, `cliFeedback/`, `asc/`, `connectivity/`, `client-config/`, `runs/` | Telemetry, TestFlight, config, run tracking |

## Database (`web/db/schema.ts`, 111 tables, 129 migrations)

| Group | Key tables |
|---|---|
| Cloud VMs | `cloud_vms`, `cloud_vm_leases` (hashed pty/rpc/ssh/preview tokens), `cloud_vm_sessions`, `cloud_vm_usage_events`, `cloud_vm_networks`, `cloud_vm_tunnels`, `cloud_vm_publications`, `cloud_vm_bases` |
| Devices & push | `devices`, `device_app_instances`, `device_tokens`, `notification_send_events` |
| Iroh | `iroh_endpoint_bindings`, `iroh_registration_challenges`, `iroh_pair_grant_issuances`, `iroh_relay_token_issuances` |
| Billing | `stripe_customers`, `stripe_subscriptions`, `apple_subscriptions`, `apple_transactions` |
| Identity | `hexclave_users/teams/team_memberships`, `stack_identity_snapshots`, `account_deletion_tombstones` |
| Coderouter | `coderouter_accounts`, `coderouter_api_keys`, `coderouter_credentials`, `coderouter_pools` |
| Other | `vault_sessions`, `runs`/`run_events`, `mcp_oauth_*`, `hang_reports`, `admin_audit_log`, team invites |

Migrations are **expand-only**, applied staging→prod by `.github/workflows/cloud-vm-migrate.yml`, gated at deploy by `tools/migration-deploy-gate.mjs`.

## How a Cloud VM works (end-to-end)

```mermaid
sequenceDiagram
  participant U as cmux CLI / app
  participant API as web /api/vm
  participant WF as services/vms workflows (Effect)
  participant FS as Freestyle provider
  participant VM as VM (cmux-tui remote daemon)
  U->>API: cmux vm new (Bearer Stack token)
  API->>WF: create workflow (idempotency key, entitlement check)
  WF->>FS: provision from images/manifest.json
  FS-->>WF: machine id
  WF-->>API: cloud_vms row (status)
  U->>API: /api/vm/tunnel → WireGuard config (private VPC)
  U->>VM: attach via WireGuard + cmux-remote (Noise link)
  Note over WF: cron idle-pause every 5 min, reaper, health
```

Model credentials are injected at the provider edge — the guest never holds the real key.

## Related server pieces outside `web/`

- `workers/iroh-v2` — iroh relay on Cloudflare; `workers/presence` — which Macs are online; `workers/ci-artifacts`, `fleet-artifacts`, `cmux-paste-text`
- `services/iroh-relay-minter` — mints relay credentials
- `vault/` (Go), `coderouter/` (Rust) — see [06-remote-and-ssh.md](06-remote-and-ssh.md) / [07-cmux-tui.md](07-cmux-tui.md)

## Local dev

`bun dev` → sources `~/.secrets/cmux.env` + `~/.secrets/cmuxterm-dev.env`, starts per-worktree Docker Postgres on `CMUX_PORT+10000`, runs Drizzle migrations, starts Next. `bun db:up|migrate|test|status|reset|down`.
