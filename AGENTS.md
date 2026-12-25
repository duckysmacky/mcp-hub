# MCP Hub - Agent Guide

MCP Hub is a self-hosted, multi-user gateway that turns **stdio (and some HTTP) MCP servers into per-user remote MCP endpoints**, and relays servers hosted elsewhere under the user's own login.

A user signs in, picks an MCP server from the operator's **catalog** (for example Taiga or Firefly III), fills in **their own** credentials, and gets an endpoint at:

```
https://<public_url>/mcp/<slug>
```

Agents (Claude Desktop, Claude Code, claude.ai, the mobile apps) connect to that URL over **Streamable HTTP** and authenticate with **OAuth 2.1**. When a request arrives, the hub resolves `(user from token, slug from path)` to that user's instance and spawns (or reuses) a child MCP process with that user's decrypted env. Users never see each other's processes or credentials.

The reference deployment is `mcp.nikdor.xyz`. The project is built to be self-hostable by others (Docker Compose, an optional bundled Postgres or an external one, an `.env`, a `settings.toml`, and a catalog file).

## Repository layout

```
.
├── AGENTS.md            # this file (CLAUDE.md is a symlink to it)
├── .context/            # design docs - the source of truth for how things should work
├── backend/             # Rust (Axum + Tokio + sqlx/PostgreSQL) - the whole server
│   └── AGENTS.md
├── frontend/            # SvelteKit SPA (TypeScript, Svelte 5), built statically, served by the backend
│   └── AGENTS.md
├── config/              # mounted into the container; settings.toml, catalog.toml and catalog.lock are ignored
│   ├── settings.example.toml # every settings key with its default
│   ├── settings.dev.toml     # local development settings
│   ├── catalog.example.toml  # example operator catalog
│   └── catalog.example.lock  # its frozen dependencies (`mcp-hub catalog lock`)
├── Dockerfile
└── docker-compose.yml
```

## Read before you work

`.context/` holds the design. Read the docs your task touches **before** writing code:

| Task touches | Read |
|---|---|
| Anything (first time in the repo) | `.context/README.md`, `.context/ARCHITECTURE.md` |
| Spawning processes, stdio, `/mcp/{slug}` | `.context/BRIDGE.md`, `.context/SECURITY.md` |
| Catalog file, env vars, `http` mode headers | `.context/CATALOG.md` |
| Remote servers, the hub as an OAuth client | `.context/REMOTE.md`, `.context/SECURITY.md` |
| Login, OAuth, tokens, consent | `.context/OAUTH.md`, `.context/SECRETS.md` |
| Encryption, env storage, passwords | `.context/SECRETS.md` |
| Database schema, migrations | `.context/DATA-MODEL.md` |
| Docker, config, self-hosting | `.context/DEPLOYMENT.md` |
| Deciding what to build next | `.context/ROADMAP.md` |
| "Why is it done this way?" | `.context/DECISIONS.md` |

If a `.context/<work-item>/` folder exists for your current task, read it as well and keep it updated as you go.

**The docs win.** If the code and `.context/` disagree, don't silently "fix" either one. Point out the conflict and ask. If you change a design (not just an implementation detail), update the relevant doc in the same change and add an entry to `.context/DECISIONS.md`.

## Non-negotiable invariants

Never break these. Details and reasoning are in `.context/SECURITY.md`.

1. **Users never supply commands, arguments, or packages**, unless the operator opts in with `[catalog] allow_custom_servers` (off by default; see SECURITY.md T11). Otherwise only catalog entries run. Either way, only packages pre-installed at pinned versions run, and there is no `npx`/`bunx` when a process starts.
2. **A child process gets only the env keys its catalog entry allows**, after `env_clear()`. The gateway sets `PATH`/`HOME` itself. Never build a shell string; always use argv.
3. **Every MCP request is resolved through the token's user.** A session id, slug, or instance id from the request is never enough on its own: ownership is checked against the authenticated user on every request.
4. **Secrets are write-only.** No API returns a secret value. Secrets are never logged, never put in error messages, and never sent to the frontend.
5. **No token passthrough.** The hub's access tokens never reach an upstream MCP server or third-party API.
6. **Tokens are opaque and stored only as SHA-256 hashes.** A token is also key material (it unwraps the user's DEK), so never log it or keep it in plaintext.
7. **URL-type env values go through `net_guard`** (resolve the host, reject loopback/private/link-local addresses). Never just compare against the string "localhost". The hub's own outgoing requests go through `outbound`, which checks the address it actually connects to; only a catalog entry's own origin is exempt.
8. **The gateway never trusts a request because it comes from localhost** (child processes run on the same host).

## Commands

```bash
# backend
cd backend
cargo fmt --all
cargo clippy --all-targets --all-features -- -D warnings
cargo test
cargo dev                                      # backend/.cargo/config.toml overrides what differs from .env
cargo run -- --settings ../config/settings.dev.toml catalog lock   # after any change to config/catalog.example.toml
cargo run -- user list                         # operator commands: see cli.rs

# frontend
cd frontend
bun install
bun run check        # svelte-check + tsc
bun run lint
bun run dev          # Vite dev server proxies /api, /oauth, /mcp, /.well-known to the backend
bun run build        # static output consumed by the backend / Docker image

# full stack
docker compose up --build
```

Before calling a task done, run fmt, clippy, and tests for every domain you touched.

## Working conventions

- **Small, focused commits** with clear messages. Prefer a sequence of incremental commits over one large one. Backend features usually land before their frontend.
- **Descriptive names.** No single-letter or cryptic identifiers except genuine loop counters. `snake_case` in Rust; idiomatic `camelCase` in TypeScript.
- **Don't add dependencies casually.** If you add a crate or npm package, say why in the commit message. Security-relevant crates (crypto, auth, process) need an explicit reason.
- **Tests come with behaviour.** Bridge, OAuth, crypto, and net_guard changes are never merged without tests.
- **Ask before:** changing the DB schema in a way that loses data, changing the token or encryption format, loosening any invariant above, or adding a new runtime to the catalog.

## Glossary

| Term | Meaning |
|---|---|
| **Catalog** | Operator-defined TOML listing allowed MCP servers, their pinned package, fixed runtime, mode, and typed env vars |
| **Catalog lock** | `catalog.lock`, committed next to the catalog: every enabled server's frozen dependency tree. The hub won't start without a matching one |
| **Secret var** | An env var with `secret = true` (the default): write-only through the API. All values are encrypted either way |
| **Template / catalog entry** | One `[[server]]` in the catalog |
| **Instance** | A user's configured copy of a catalog server, custom server, or remote server: slug, profiles, fallback profile, disabled tools, enabled flag |
| **Profile** | One named account on an instance (up to 10): label plus its own encrypted env values or OAuth connection. Invisible until a second profile is added |
| **Custom server** | A server definition a user writes themselves, stored on their instance. Only on hubs with `allow_custom_servers` |
| **Remote server** | A server the hub doesn't run: a URL and how to log in there. From the catalog, or by URL on hubs with `allow_custom_remotes` |
| **Connection** | A user's OAuth login at a remote server, with the hub as the client. Tokens are encrypted under the user's DEK |
| **Slug** | URL segment of an instance. Unique **per user**, not globally; several users may each have `/mcp/taiga` |
| **Session** | One MCP session (`Mcp-Session-Id`); until v3 each session owns one child process |
| **Grant** | A user's OAuth approval for one client and one instance; shown in the UI and revocable |
| **DEK** | A user's random data encryption key; encrypts all of that user's env values |
| **Wrap** | The DEK encrypted under a key derived from the password, a web-session token, an auth code, or an OAuth token |
| **Mode `stdio`** | The hub spawns a child per session and bridges stdin/stdout to Streamable HTTP |
| **Mode `http`** | One upstream HTTP MCP process per instance, holding no credentials; the hub reverse-proxies and injects the user's credentials as request headers |
