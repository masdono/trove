# Redis-Svelte

A Redis-compatible in-memory database with an embedded Svelte management console, written in Rust.

## Architecture

### Rust Crates
- **redis-protocol** - RESP2/RESP3 protocol codec
- **redis-storage** - Storage engine (journal, keyspace, expiry, eviction, snapshots)
- **redis-consensus** - Raft-based consensus (replication, membership, promotion, fencing)
- **redis-control** - Control plane with PostgreSQL authority
- **redis-scripting** - Lua 5.1-compatible scripting engine
- **redis-api** - HTTP management API (Axum)
- **redis-cli** - CLI entry point and server
- **redis-test** - Test utilities

### Svelte Console
- **console** - Embedded management console (Svelte 5, TypeScript, Tailwind CSS)

## Features

### Milestone A (Foundation) - In Progress
- [x] RESP2/RESP3 protocol codec
- [x] Append-only journal with CRC32 checksums
- [x] Ordered mutation executor and keyspace
- [x] Logical expiration with absolute deadlines
- [x] Svelte console structure with Tailwind CSS
- [x] PostgreSQL authority schema
- [x] Fault simulation traits
- [x] Reference contract inventory
- [x] Differential runner

### Milestone B (HA Preview) - Planned
- [ ] API and probes
- [ ] Identity bootstrap
- [ ] Core RBAC
- [ ] Metrics
- [ ] Unattended trusted join/rejoin
- [ ] Three PostgreSQL-coordinated nodes
- [ ] Quorum durability
- [ ] Forwarding
- [ ] Transactions
- [ ] Lua core
- [ ] Recovery and fleet view

### Milestone C (Production Candidate) - Planned
- [ ] All A-B criteria
- [ ] Backend suites (MariaDB, MongoDB)
- [ ] User and service account administration
- [ ] Alert fault drills
- [ ] Managed voter limits
- [ ] Replacement and retirement drills
- [ ] Migration and operational gates

## Quick Start

### Prerequisites
- Rust 1.78+
- Node.js 20+
- PostgreSQL 16+

### Development

```bash
# Start PostgreSQL
docker-compose -f docker/docker-compose.yml up -d postgres

# Build and run server
cd crates/redis-cli
cargo run -- start

# In another terminal, start console dev server
cd console
npm install
npm run dev
```

### Docker

```bash
docker-compose -f docker/docker-compose.yml up --build
```

## Configuration

The server uses TOML configuration with environment variable overrides:

```toml
# config.toml
[server]
data_directory = "/var/lib/redis-svelte"
bind_address = "0.0.0.0:6379"
management_bind = "127.0.0.1:8080"
probe_bind = "127.0.0.1:9090"
enable_console = true

[database]
provider = "postgresql"
connection_string = "postgresql://redis:redis@localhost/redis_svelte"

[cluster]
name = "redis-svelte"
auto_join = true
```

Environment variables use `REDIS_SVELTE__` prefix with `__` as separator:
```bash
REDIS_SVELTE__SERVER__BIND_ADDRESS=0.0.0.0:6379
REDIS_SVELTE__DATABASE__CONNECTION_STRING=postgresql://...
```

## API Endpoints

### Health Checks (no auth)
- `GET /health` - Readiness
- `GET /health/ready` - Traffic readiness
- `GET /health/live` - Liveness
- `GET /health/startup` - Startup status

### Cluster Management
- `GET /api/v1/cluster/status` - Cluster status
- `GET /api/v1/nodes` - List nodes
- `GET /api/v1/nodes/{id}/status` - Node status
- `POST /api/v1/nodes/{id}/admit` - Admit node
- `POST /api/v1/nodes/{id}/promote-voter` - Promote to voter
- `POST /api/v1/nodes/{id}/drain` - Drain node
- `POST /api/v1/nodes/{id}/remove` - Remove node

### Configuration
- `GET /api/v1/config` - Get config
- `POST /api/v1/config/validate` - Validate config
- `PUT /api/v1/config` - Update config (requires If-Match)

### Operations
- `GET /api/v1/operations` - List operations
- `POST /api/v1/operations` - Create operation

### Keys
- `GET /api/v1/keys` - Scan keys
- `POST /api/v1/keys/inspect` - Inspect key
- `DELETE /api/v1/keys` - Delete keys

### Monitoring
- `GET /api/v1/metrics` - Prometheus metrics
- `POST /api/v1/metrics/query` - Query metrics
- `GET /api/v1/alert-rules` - List alert rules
- `POST /api/v1/alert-rules` - Create alert rule
- `GET /api/v1/alerts` - List alerts

### Backups
- `GET /api/v1/backups` - List backups
- `POST /api/v1/backups` - Create backup

## Development

### Running Tests
```bash
cargo test --workspace
cd console && npm test
```

### Linting
```bash
cargo clippy --workspace
cd console && npm run lint
```

### Building Release
```bash
cargo build --release --workspace
cd console && npm run build
```

## License

MIT