# 10 — Testing, CI & release

## Test layers

| Layer | Location | Framework | How it runs |
|---|---|---|---|
| macOS unit/integration | `cmuxTests/` (~1,330 files) | Swift Testing (`@Test`, `#expect`) | scheme `cmux-unit` via `scripts/test-unit.sh`; keep wiring in sync with `scripts/sync-test-wiring` |
| macOS UI | `cmuxUITests/` (71) | XCUITest | `scripts/ui-test` |
| CLI | `cmuxCLITests/` + `cmuxCLITestSupport/` | Swift | CLI behavior, agent-hook regressions |
| Socket API v1 / e2e | `tests/` (`cmux.py` client, `test_*.py`) incl. `tests/browser-parity/` | Python, Node | `scripts/run-tests-v1.sh` on a UTM macOS VM |
| Socket API v2 | `tests_v2/` (146) e.g. `test_browser_api_*.py` | Python | `scripts/run-tests-v2.sh` (tagged `cmux DEV.app`, socket `/tmp/cmux-debug-tests-v2.sock`) |
| Web | `web/tests/` (641), `web/e2e/` | `bun test`, Playwright | `web/scripts/run-tests.sh`; `bun db:test` against real Postgres |
| iOS | `ios/cmuxPackage/Tests`, `ios/cmuxUITests`, `ios/tests/` | Swift Testing / XCUITest | `swift test --package-path ios/cmuxPackage` |
| cmux-tui | `cmux-tui/crates/*/tests`, `bindings/*/tests`, `bindings/conformance` | cargo test + per-language | MSRV check `cargo +1.91.0 check --workspace --locked` |
| Static checks | — | Python | `python3 scripts/verify-local.py [--list|--only <id>|--swift-changed|--all]` |

Policy (`skills/cmux-testing/SKILL.md`): commit the **failing regression test first**, then the fix; PRs record red→green of the same command plus an "Observed / Not run" section.

## CI (`.github/workflows/`, ~258 files)

| Category | ~# | Examples |
|---|---|---|
| Core PR CI & lanes | 15 | `ci.yml`, `ci-macos.yml`, `ci-ui-tests.yml`, `ci-web.yml`, `test-e2e.yml`, `linux-tests.yml`, `fast-checks.yml`, `remote-daemon.yml` |
| CI infra / janitors | 35 | `ci-queue-janitor.yml`, `ci-stale-run-janitor.yml`, `runner-canary.yml`, `resolve-runners.yml` |
| macOS release / nightly | 21 | `release.yml`, `nightly.yml`, `nightly-sign.yml`, `update-homebrew.yml`, `build-ghosttykit.yml` |
| "cmux-next" train | 41 | `cmux-next.yml`, `nightly-next-train.yml`, `stable-next.yml` |
| Cloud | 27 | `cloud-vm-migrate.yml`, `cloud-vm-image-bake.yml`, `cloud-machine-tests.yml` |
| iOS & Iroh | 15 | `test-ios.yml`, `ios-e2e.yml`, `iroh-release-gate.yml` |
| Web | 16 | `web-validation.yml`, `billing.yml`, `backend-migrations.yml` |
| cmux-tui & SDKs | 28 | `cmux-tui.yml`, `cmux-tui-sdks.yml`, `sdk-publish-{npm,python,crates,go,java}.yml`, `coderouter-ci.yml` |
| Review bots / triage | 20 | `auto-triage.yml`, `red-autofix.yml`, `merge-freeze.yml`, `cla.yml`, `risk-tier.yml` |

Review tooling outside workflows: `.coderabbit.yaml`, `.greptile/`, `.github/review-bot-rules/*.md`, `.github/review-fabric.md`. Merges happen via `gh-merge-green` after an independent review-agent pass (see `CLAUDE.md`).

## macOS release pipeline (`release.yml`)

```mermaid
flowchart LR
  T[v* tag] --> V[check Sparkle build # monotonic]
  V --> G[download prebuilt GhosttyKit]
  G --> B[universal Release build + Go tunnel/daemon]
  B --> S[inject Sparkle keys/feed, embed profiles, thin arm64/x86_64]
  S --> C[codesign → smoke launch + CLI smoke]
  C --> N[notarize app + DMGs → staple → syspolicy_check]
  N --> P[Sentry dSYMs → appcast → GitHub release → R2]
  P --> H[update-homebrew.yml bumps cask]
```

Nightly: `nightly.yml` (cron, only if `main` changed) → `nightly-sign.yml`; users opt in via Settings → "Receive nightly builds".

## Key scripts

| Script | Purpose |
|---|---|
| `scripts/setup.sh` | Check Xcode/Metal, init submodules, Zig, Rust toolchain, GhosttyKit |
| `scripts/reload.sh --tag X` | Tagged Debug build (`--launch`, `--build-only`) |
| `scripts/verify-local.py` | Local static preflight |
| `scripts/test-unit.sh`, `run-tests-v1.sh`, `run-tests-v2.sh`, `run-e2e.sh`, `run-linux-tests.sh` | Test runners |
| `scripts/bump-version.sh` | Marketing/build version |
| `scripts/cmux-debug-cli.sh` | Drive a tagged dev app's CLI |
| `scripts/merge-main.sh`, `gh-merge-green` | Branch sync / merge |
| `scripts/sparkle_generate_appcast.sh`, `sign-cmux-bundle.sh` | Release signing |
