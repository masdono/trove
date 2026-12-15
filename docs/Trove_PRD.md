# Trove: a Redis-compatible in-memory database
## Product requirements and delivery backlog · Draft 1.2

**Decision requested** — Approve a Rust server with an embedded Svelte management console, one writable primary per replication group, and a single database-backed configuration. The first production target is the Redis 7.2 standalone client contract. Full Redis compatibility remains a wider product objective. No implementation, benchmark or compatibility result is implied by this specification.

A .NET service should be able to connect to any member, run an existing Lua-backed queue transaction, lose the primary, reconnect to a surviving address and observe every acknowledged durable change. The operator should be able to explain that sequence from one timeline.

## 1. Scope and success

|ID|Requested capability|Proposed release condition|
|---|---|---|
|R01|Full Redis compatibility|Versioned coverage report with zero unexplained differences. Any unresolved difference limits the release claim.|
|R02|Full Lua support|Reference Lua API, script and function lifecycle, error semantics, library behavior and effects survive forwarding and recovery.|
|R03|One primary, many replicas|Majority election, safe reconfiguration and automatic promotion pass partition tests.|
|R04|Single DB configuration and coordination|One active backend manages desired state, membership requests, registry and operations. PostgreSQL first, MariaDB and MongoDB before three-backend certification.|
|R05|Automatic local discovery|Peers appear without IP lists on supported networks, with a registry fallback.|
|R06|Automatic write routing|Every healthy client endpoint accepts ordinary Redis connections and transparently routes writes.|
|R07|Local append-only persistence|Crash-safe journal, compacted checkpoints, retention and automatic reclamation on each data node.|
|R08|Stale key pruning|Expired keys disappear logically, memory is reclaimed within budget, persistent values remain protected.|
|R09|Automatic conflict resolution|Resolve uncommitted branches and stale configuration deterministically. Escalate contradictory committed history.|
|R10|Built-in web management|Authenticated browser workflows cover installation through recovery.|
|R11|Rust and Svelte|Rust data and administration services ship with compiled Svelte and TypeScript assets.|
|R12|Automated node lifecycle|Trusted hosts onboard and rejoin unattended. Replacement, retirement and voting changes enforce identity, capacity and quorum policies.|
|R13|Management API, health checks and status|Versioned HTTP contracts distinguish runtime health, client readiness, primary authority and cluster state.|
|R14|Management user administration|Federated and optional local accounts, scoped access, session control, machine credentials and audit pass isolation tests.|
|R15|Monitoring, thresholds and alerts|Built-in charts, configurable rules, delivery and escalation pass the outage matrix.|

**Users.** Application teams need client compatibility and stable semantics. Platform operators need repeatable installation, controlled promotion and bounded recovery. Security administrators need attributable changes and narrowly scoped data access. Support staff need diagnostics without unrestricted key access.

**Initial boundaries.** One group holds one full dataset per member. Additional replicas increase redundancy and optional read capacity. They do not partition the keyspace. Multi-writer conflict merging, geographic active-active writes, and an embedded SQL query engine are outside the initial design. A standalone node supports development with no failover guarantee.

### Compatibility policy

Freeze a specific 7.2 patch and digest during milestone A as a reproducible test oracle. This is a proposed interoperability baseline, not a production installation recommendation. Record reference settings, locale, protocol, ACLs, time and random seeds. Repeat against each later target independently. Valkey and KeyDB are comparison engines. Do not infer support from their shared command names.

|Surface|Required evidence|
|---|---|
|Wire and sessions|RESP2 and RESP3, inline requests where accepted, binary payloads, HELLO, AUTH, pipelining, connection state, pushes, blocking, cancellation and exact error classes.|
|Data and scripting|All inventoried commands, aliases, deprecated forms, options, return types, mutation effects, expiration, transactions, scripts, functions and permitted libraries.|
|Operations|Report differences for CONFIG, ROLE, INFO, MODULE, DEBUG, replication controls, ACL persistence, cluster commands and any restricted administrative behavior. Separate real node status from proxied session status.|
|Interoperability|Separate profiles for Redis Cluster clients and slot semantics, Sentinel APIs, PSYNC with external servers, RDB/AOF interchange, native modules and newer bundled command families. Internal replication and journal formats provide no automatic interchange guarantee.|

Each matrix row stores target version, command/subcommand, argument grammar, flags, key extraction, ACL category, examples, expected reply and side effects, direct and forwarded evidence, discrepancy owner and status. Allowed statuses are untested, passing, divergent, intentionally restricted and unsupported. Only passing counts toward parity. Report numerator and denominator by family. A scoped preview may ship with disclosed gaps. A full profile requires all its rows, including negative cases, to pass. A single feature story may generate hundreds of test cases.

## 2. Architecture and execution contract

|Component|Responsibilities|
|---|---|
|Rust transport|Tokio listeners, TLS, bounded buffers, RESP codec, connection state and proxy streams.|
|Rust execution core|One serial mutation order per group. Use immutable batch views for staged changes, parallelize network, persistence and snapshot work. Benchmark before introducing parallel writes.|
|Rust scripting|Isolated Lua 5.1-compatible VM through a reviewed binding, with reference globals and permitted libraries. Include native runtime components in dependency review.|
|Rust storage and consensus|Use a maintained Raft implementation behind a storage interface. Persist consensus metadata and a single authoritative append-only mutation log. Avoid two independent commit sequences.|
|Rust control service|Database adapter, revision reconciler, discovery, secure join, status publication and versioned HTTP API.|
|Svelte console|TypeScript, accessible responsive controls, static assets embedded in the server, typed API and event stream. No external CDN.|

**Write path.** Authenticate, route to current primary, check execution privileges and memory, serialize and evaluate against the committed state plus earlier ordered effects. Prepare a logical batch with all resolved effects, including generated IDs, pop choices, deadlines and evictions. Replicate the batch, sync it on a majority of voting data nodes, advance commit, apply in order, publish notifications and reply. A group commit may amortize sync costs. A dependent batch cannot become visible before its predecessors. Rejected proposals discard speculative state. After leadership loss a pending outcome may be unknown.

**Read path.** The default listener sends the whole client session to the primary. Use a current-term quorum-confirmed read index and wait for local application before serving a fresh read. Batch concurrent barriers where safe. A separate opt-in listener may serve stale read-only queries below configured lag and contact-age limits, initially 1 second each. Disable it when either measure is unknown. Refuse mutations there. Report the selected consistency policy in the console.

**Session contract.** Preserve command ordering, SELECT, client name, RESP version, ACL identity, watches, blocking operations, script context, tracking, subscriptions and WAIT offsets. Multiplex transport only with logical session isolation. One internal hop maximum. Forwarding credentials use mutually authenticated identities and scoped session assertions. Enforce authorization again at execution. On loss of upstream connection, close the downstream session when any result or state is uncertain. Do not replay sent writes, including increments, pops or scripts. Clients reconnect and rebuild subscriptions. A dead entry node cannot route traffic, so configure multiple reachable seed addresses or a health-checked endpoint.

**Lua contract.** Support EVAL, EVALSHA, read-only variants, SCRIPT subcommands including debug behavior in the certification inventory, FUNCTION management, FCALL and FCALL_RO. Test redis.call, pcall, log, ACL checks, reply helpers, cjson, cmsgpack, bit, struct and version-specific APIs. Deny host file, process and network access. Set a proposed 5-second busy threshold and expose elapsed time. Long execution must leave consensus heartbeats and permitted control commands responsive. A runtime error can leave earlier writes intact. Record the effects before replying with that error. Never rerun the script during replay. Persist libraries, distinguish volatile script caches, and disclose any disabled debug facility as a gap.

## 3. Coordination, promotion and recovery

**Authority boundary.** One selected external database coordinates administrative intent and the node registry. The replicated log alone determines the live voting set, current writer and committed data. This separation prevents a restored database row from appointing a second writer. Ordinary GET and SET do not query the database. If database ownership of elections is mandatory, redesign the protocol before implementation and requalify availability. Never operate two election authorities.

1. Bootstrap a new cluster once using a unique database transaction, stable UUID and explicit initial member identities. Local settings contain only node identity, data directory, bind hints, DB secret reference and trust roots. Refuse to reinitialize an existing data directory with a new identity.
2. Advertise cluster ID, node ID, protocol version and endpoints on permitted interfaces using limited-scope multicast. Never advertise credentials. Deduplicate by identity, verify a mutual TLS challenge and require admission by an administrator or preapproved enrollment policy. Poll the registry when multicast is blocked. Discovery cannot change voting rights.
3. A new member becomes a non-voting learner. Verify its checkpoint and catch up through the committed index. Require matching protocol support, health and an approved revision before adding a voter through joint consensus.
4. Use three voting data nodes by default, with optional extra non-voting replicas. Majority equals floor(N/2) + 1. Three voters tolerate one unavailable voter, five tolerate two. Two voters require both. Count configured voters only. Spread voters across failure domains.
5. Proposed test defaults are 250 ms heartbeats and randomized 1.5–3 s election timeouts. On missed heartbeats eligible voters use pre-vote, durable term and one vote per term, with last-log term and index freshness. A winning leader commits a current-term barrier, applies prior entries, checks clock health and enables service. Publish the observed term to management when possible.
6. A stale leader cannot collect a valid majority for fresh operations. Reject obsolete terms, close uncertain sessions and demote on lost authority. Returning nodes keep matched history, archive and truncate conflicting uncommitted suffixes and fetch missing records. If below retention floor, install a verified snapshot. Never resolve key conflicts by wall-clock timestamp.

|Incident|Service behavior|Resolution and evidence|
|---|---|---|
|Control DB unavailable|Existing qualified group continues reads, writes and elections. Freeze administrative edits, new admissions and bootstrap.|Display stale registry, retry with jitter and compare revisions before resuming. A blank node cannot self-elect.|
|Majority lost|Stop strict reads and writes. Never shrink membership to reachable nodes automatically.|Restore original majority, verify committed prefix and elect. Disaster restore requires explicit new identity and isolation of old group.|
|Former primary rejoins|Keep it non-serving until verified.|Record winning term, discarded index range, archive digest and final state comparison.|
|Concurrent config edits|Reject stale expected revision with HTTP 409.|Return field-level differences, require explicit resubmission and retain both actors in audit.|
|Committed digest mismatch|Quarantine affected member. Halt group if no trustworthy majority exists.|Preserve evidence, compare at identical index and logical time, restore from verified peers or backup.|
|Disk full or sync failure|No durable vote for failed append. Step down if local leader storage fails.|Alert, free safe space, verify journal and catch up before readmission.|
|Clock jump|Never use wall time to elect. Fence time-sensitive service on unsafe drift.|Alert above proposed 250 ms offset, require healthy time before promotion or expiry processing.|

Strict mode targets zero lost acknowledged mutations after any failure leaving a valid majority with intact durable storage. It does not promise recovery after loss of all copies, operator deletion or storage that falsely acknowledges sync. Optional asynchronous cache mode is separate future work with a nonzero, potentially unbounded loss window during lag. WAIT and WAITAOF must report their actual specified conditions independently of election safety.

### 3.1. Unattended node lifecycle · R12

**Operator outcome.** Once an administrator sets the cluster policy, a provisioner can launch a trusted host and start the service. It registers, downloads configuration, synchronizes and accepts client connections without a primary IP, per-node console approval, manual replication commands or restarts of existing members. E08 supplies discovery and configuration. E09 owns consensus. E13 automates the workflow across both.

#### Minimal deployment example

```toml
[cluster]
name = "production-cache"
auto_join = true

[database]
provider = "postgresql"
connection_string = "${CONFIG_DB_CONNECTION}"

[node]
data_directory = "/var/lib/cache"
identity_file = "/etc/cache/node.pem"
```

The Rust bootstrap loader resolves the environment reference without logging its value. The identity bundle contains a unique node certificate, private key and issuer chain. Provision trust roots independently through the host trust store or a protected mount. A cluster name resolves to one immutable UUID in the selected registry. Verify the UUID against the authorized identity and pin it in local metadata. A base image must never contain an enrolled node identity or an initialized data directory. Automatic endpoint selection uses reachable addresses on approved interfaces. An explicit advertised address is optional for NAT or multi-interface hosts.

**First cluster creation.** Auto-join alone never creates a cluster. An authorized provisioning job reserves the cluster UUID and initial voter identities in a single transaction. Competing attempts converge on the same record. Initial members use the same genesis configuration and require a majority before enabling writes. A missing registry entry causes ordinary nodes to wait with bounded exponential backoff and jitter. Never create a separate cluster after a lookup timeout.

#### Central policy defaults

|Setting|Proposed default|Behavior|
|---|---|---|
|Discovery and registration|Enabled|Use registry and permitted local discovery together. Optional seed addresses supplement both.|
|Admission|Automatic for enrolled identities|Require mutual TLS, correct cluster scope, authorized issuer, allowed node role and unique identity. Unknown but authenticated candidates await review. Reject revoked credentials.|
|Configuration and sync|Automatic|Fetch the approved revision, validate capabilities and disk headroom, then install checkpoint and deltas.|
|Activation and rejoin|Automatic|Pass the readiness checks below. Retry transient failures without creating a second membership.|
|Voter policy|Managed, target 3, maximum 3, minimum 3 for established HA groups|Keep excess nodes as non-voting replicas. Allow explicit manual voter management. Validate minimum ≤ target ≤ maximum and prefer odd steady-state targets.|
|Placement and concurrency|Separate failure domains, one membership change per group|Prefer eligible candidates in missing domains, then highest durable index, then stable UUID order. Block on unsatisfied required placement.|
|Health stabilization|30 s, applied lag ≤1 s|Require uninterrupted healthy samples and a verified catch-up barrier. Reset the timer after a failed sample.|
|Suspect and replacement intervals|15 s and 10 min since last confirmed contact|Require corroborating peer observations. Election timers remain independent. Maintenance suppresses automatic replacement.|
|Desired capacity|Explicit desired node count or named deployment slots|Without declared capacity, accept eligible scale-out and disable automatic scale-in. Never retire an extra node solely because the voting target is met.|
|Drain timeout|60 s|Stop new sessions, allow bounded completion and close remaining sessions with uncertain outcomes. Never replay them.|
|Retirement and replacement|Automatic for authorized scale-in or a confirmed failed slot with eligible replacement|No automatic disk wipe or cloud instance termination. Retain removal records until an audited identity-retention policy permits cleanup.|

All intervals and limits are proposed cluster settings. Existing configurations upgrade to manual admission until a trusted enrollment policy is provisioned. Support pausing automation per cluster or node. Pausing does not interrupt elections or abandon a committed membership transition.

#### State transitions and ownership

|State|Worker action|Next state or exception|
|---|---|---|
|Discovering|Resolve registry and peer endpoints, verify cluster and identity, claim an incarnation.|Registered, waiting for DB, or quarantined.|
|Registered|Evaluate the current enrollment policy and verify proof of possession.|Pending approval, rejected or configuring.|
|Configuring|Fetch signed or authenticated revision, validate local resources and network reachability, persist applied hash.|Joining or blocked with a reason.|
|Joining / syncing|Request learner membership once, download verified checkpoint chunks and apply ordered log deltas. Resume after interruption if the generation remains valid.|Catching up or retrying. Keep client readiness false.|
|Catching up|Confirm applied index covers a captured leader barrier, matching digest at that index, current revision and stable health.|Ready replica. Repeat verification on term or revision change.|
|Ready replica|Accept sessions through the normal routing policy. Evaluate placement and voter limits.|Remain non-voting or enter a committed voting transition.|
|Suspect / offline|Recheck peer communication, committed membership and maintenance status. Retain existing vote count.|Rejoin, await replacement or alert.|
|Draining|Withdraw readiness, transfer leadership if necessary, drain sessions and verify replacement or safe scale-in.|Retired after committed removal. Otherwise pause and report reason.|
|Retired / quarantined|Deny service and new admissions for the fenced identity. Preserve disk and audit evidence.|Require explicit remediation and a fresh identity for a retired host.|

A registry state is an observation, never a vote. Record node UUID, certificate fingerprint, deployment slot, incarnation, failure domain, policy revision, operation ID, last successful contact, sync generation, applied index, transition time and reason. The reconciler uses a unique operation key per cluster, slot, desired generation and action. On restart it reads committed membership before retrying. Recheck desired revision and leadership at each irreversible boundary. A configuration DB outage freezes new lifecycle decisions. An already committed consensus transition can finish. Established healthy service continues under the last applied policy.

#### Rejoin, conflict and retirement rules

- **Restart with intact storage.** Verify persisted membership, certificate and log identity. Resume from a matching index or install a fresh checkpoint if history was pruned. A returning voter retains its committed membership. Never grant an additional vote. A returning former primary must establish current authority before serving.
- **Duplicate identity.** Reject a second active registration for the same UUID or certificate and preserve the verified incumbent. If ownership is ambiguous, fence the disputed identity from service, alert and require re-enrollment. Use an exclusive local data-directory lock, durable incarnation binding and authenticated peer checks. A copied private key plus copied voter state can violate consensus assumptions. Require unique, preferably non-exportable credentials and never restore a voter image onto two running hosts.
- **Failure replacement.** Confirm failure from a quorum of current voters, verify desired capacity, maintenance and safe membership, then choose a ready spare or request a fresh enrolled node from an optional provisioning adapter. Without a spare or adapter, expose a capacity deficit and retry. Bind one replacement to the slot and catch it up first. For three voters A/B/C with C offline, transition from A/B/C to A/B/D using joint consensus. Both majorities must approve. Count the cap against each stable configuration. Temporary overlap has no independent voting rule. Revoke C after removal. If C recovers before the change starts, cancel redundant replacement after health verification. Once joint consensus starts, finish it safely.
- **Automatic decommissioning.** A reduced desired count or authorized slot retirement starts scale-in. Prefer idle non-voters, preserve required zones, and transfer the primary before removal. Block removal below the minimum, without both required majorities or during an incompatible transition. Persist a removal marker in committed state, revoke access, update the registry and retain the old disk. A missed heartbeat or expired registry row alone never removes a voter.
- **Empty disk or retired host.** Treat a lost voter disk as a replacement with a new identity. Reject reactivation from stale backups or retired credentials even if the registry is restored. Reuse a physical host only after explicit reprovisioning. Never promote a replacement when the surviving group lacks quorum.

#### Management and release evidence

Add a **Node lifecycle** page showing desired versus actual capacity, admission status, role, zone, synchronization progress, readiness gates, voting limits, last successful contact, blocked reason and next retry. Viewers inspect only. Operators may retry a safe job or pause automation. Admins edit enrollment and placement, approve pending identities, authorize retirement and resume after a security conflict. Use the existing revision, operation, event and audit APIs. Expose GET /api/v1/nodes/{id}/lifecycle and lifecycle actions through POST /api/v1/operations. Include actor or policy revision, old and new membership, majority calculations and correlation ID in every transition record.

Track time to readiness, pending admissions, rejected duplicates, sync retries, current versus desired voters, capacity deficit and blocked jobs. Alert immediately on identity collisions or quorum loss and after 10 minutes of stalled onboarding. On the section 6 hardware, run 30 fresh joins of a 1 GiB dataset under 10k ops/s. Target p95 ≤120 seconds from service start to readiness including stabilization. Repeat with multicast disabled. Test a crash after each persisted transition, stale registry restoration, interrupted snapshot, simultaneous joins, controller restart and retired-host return. Release requires no duplicate memberships, unauthorized activations or acknowledged strict write loss.


## 4. Storage lifecycle and pruning

Each node stores hard state, versioned segments, checkpoint generations, manifest and an isolated repair directory. Validate cluster ID, checksum, monotonic index and framing before application. Recover the latest valid published checkpoint and replay only proven committed batches. Preserve valid uncertain log entries for consensus reconciliation. A torn uncommitted final record is repairable after archiving. A damaged committed record is a recovery incident.

**Proposed rewrite policy.** Rotate segments at 128 MiB. Evaluate every 30 seconds. Start one rewrite when retained journal bytes exceed 256 MiB and estimated reclaimable bytes reach 50%, or an operator requests it. Reserve space for the new base, concurrent deltas and safety margin before starting. Warn at 80% disk use, enter protective admission control at 95% and retain recovery capacity. Never delete live segments to satisfy a quota.

At committed index K, pin a consistent view, rotate the tail, write a temporary base, verify its digest, sync files, atomically publish the manifest and sync the directory. Only then release the prior generation after backup, reader and replication pins permit. Keep a lagging follower from pinning the disk indefinitely by marking it for checkpoint transfer before releasing its old pin. Crash-test every sync and rename boundary.

|Meaning of stale|Required action|
|---|---|
|Deadline elapsed|Use absolute deadlines. Hide expired values on access, schedule active cleanup with version checks and replicate authoritative removal. Replay must never extend a TTL.|
|Overwritten value or tombstone|Retain until no snapshot, reader or replication requirement can expose the old version. Reclaim large objects asynchronously.|
|Cold key without TTL|Preserve indefinitely by default. Enable explicit memory eviction only by policy. Never infer business obsolescence from inactivity.|
|Memory pressure|Default noeviction. Test all target volatile and allkeys policies, including volatile-ttl. Leader records selected victims so followers converge.|

Start active expiry with a 2 ms budget per 20 ms tick, adapt to overdue count and oldest age under a configurable CPU ceiling. Track logical removals, physical frees, pinned bytes and allocator RSS separately. A stalled background free queue must backpressure writes before exhausting memory.

## 5. Management and security

|Record|Required fields and constraints|
|---|---|
|clusters|UUID, name, desired revision, latest observed term, creation time. Observed role is informational.|
|config_revisions|Cluster, revision, parent, schema version, canonical JSON, hash, author, reason, activation class. Unique cluster and revision. Immutable.|
|nodes and observations|Stable node UUID, certificate identity, endpoints, build, zone, observed role, term, offsets, health, applied hash, last seen. Expired observations mean unknown health.|
|operations|Cluster, job UUID, unique idempotency key, request hash, expected revision, actor, status, steps, outcome, timestamps. Reject key reuse with different payload.|
|audit_events|Event ID, actor, action, resource, correlation ID, before/after hashes, outcome and timestamp. Append-only with external export and restricted retention controls.|

**Configuration workflow.** Validate schema, semantic constraints, mixed-version capabilities and resource headroom. Show proposed diff, affected nodes and hot, rolling or consensus-required classification. Save desired revision and audit together. Apply local tuning independently. Commit safety-sensitive changes through the replication group with revision hash and activation index. Mark success after required acknowledgements. On partial failure show pending or rejected nodes. Rollback creates a new forward revision. Reject restored DB revisions behind the last committed control revision pending explicit reconciliation. Store secrets as references only.

**Backend contract.** Implement atomic create-if-absent, expected-revision updates, consistent reads, ordered revision scans, durable operation claims and audit transactions. Use PostgreSQL row transactions with optional notifications, MariaDB InnoDB transactions and MongoDB replica-set transactions with majority durability. Polling is the correctness fallback. A cluster uses one backend at a time. Backend migration requires freezing edits, copying and verifying revision hashes, fencing the old writer and switching bootstrap references.

|Console workflow|API under /api/v1|Authorization and outcome|
|---|---|---|
|Overview and topology|GET /cluster, /nodes, /events|Viewer sees term, majority, current leader, lag, storage, alerts and observation age. Event gaps trigger a fresh fetch.|
|Configuration|GET /config, POST /config/validate, PUT /config with If-Match|Admin previews a redacted diff and tracks application. Reject missing preconditions with 428.|
|Peer management|POST /nodes/{id}/admit, /promote-voter, /drain, /remove under the node path|Admin sees before/after majority and learner status. Unsafe changes fail before execution.|
|Maintenance|POST /operations, GET /operations/{id}|Operator initiates transfer, rewrite, backup or validation. Admin authorizes destructive restore to an isolated target. Return 202 and job ID.|
|Key inspection|GET /keys with cursor, POST /keys/inspect|Separate data permissions. Limit pages to 100 keys and previews to 4 KiB. Mask values by default. Never issue unbounded KEYS from the UI.|
|Audit and diagnostics|GET /audit, /metrics, /diagnostics|Restricted auditor, scraper and support roles. Show UTC timestamp with optional browser-local display.|

Use distinct data, peer and management listeners. Default management bind is loopback until TLS and admin enrollment are configured. For federated access use OIDC with MFA at the identity provider. For all browser access use short-lived secure browser sessions, anti-CSRF tokens, CSP, origin checks and rate limits. Separate Trove ACLs from management roles. Require explicit data access even for cluster admins. Refuse anonymous remote access. Restrict file permissions and use encrypted volumes and encrypted backups. Audit attempts without raw key values, script text, passwords or tokens. Support keyboard navigation, focus restoration, descriptive labels and text equivalents for health colors.

Operation states are queued, validating, running, succeeded, failed and cancelled. Persist progress before returning success. A restarted worker reconciles actual cluster state before retrying an irreversible step. During a DB outage expose read-only local diagnostics and buffer bounded operational events with a visible gap indicator if overflow occurs.

### 5.1. HTTP API, health checks and status · R13

Ship a versioned Rust HTTP management API on every node. Svelte, CLI automation and third-party monitoring consume the same contracts. Trove commands remain on the RESP listener. Expose OpenAPI 3.1 JSON at GET /api/v1/openapi.json and authenticated offline documentation at /docs. Document schemas, examples, scopes, error codes and pagination. Block unversioned breaking changes in CI.

#### Probe contract

The following routes are absolute. Serve GET and HEAD on a private probe listener restricted to configured monitoring networks or authenticated probes. Use no-store, a zero-length HEAD body and minimal JSON such as `{"status":"pass"}` for GET. Return 200 for pass and 503 for fail. Do not redirect to login or disclose addresses, names, stack traces or configuration. Probes read bounded in-process snapshots. They must never issue writes, run Lua, wait for a database call or scan keys.

|Endpoint|Pass condition|Operational use|
|---|---|---|
|/health/startup|Local initialization and required initial recovery or checkpoint installation finished. Latch success for this process.|Allow a deployment-specific recovery budget before applying liveness checks.|
|/health/live|Process watchdog and essential runtime loops make progress. Detect a stalled loop after 10 s. Long-running Lua does not stop the independent watchdog.|Only this check may drive automatic process restart after startup.|
|/health/ready|Default client endpoint accepts new sessions and can execute or forward to a quorum-confirmed writer. Require activation, current routing evidence, no drain and no fencing.|Route ordinary clients through any ready member.|
|/health/writable|Ready and locally the current primary with a fresh quorum confirmation and functioning local persistence.|Optional direct-primary routing. Healthy replicas return 503.|
|/health/readable|The configured optional replica-read listener can serve within its lag and contact-age limits.|Return 503 if disabled, stale, syncing or draining.|
|/health|Exact alias of /health/ready.|Simple load balancers.|

Use readiness evidence no older than 2 s, invalidate immediately on known loss of authority, and recheck authorization and consensus for each actual operation. Probe results cannot confer write authority. Target local probe p99 ≤50 ms under the section 6 load. Suggested checks every 2 s with 1 s timeout and three consecutive liveness failures. During a registry outage, an established healthy group can remain ready while administrative changes fail. A learner may be live while unready. A minority partition must fail strict readiness without triggering a restart loop.

#### Authenticated routes

All paths below are relative to /api/v1. Enforce object and cluster scope for every lookup and event subscription. Resolve node identity by UUID. Return 404 for resources outside the caller's visible clusters.

|Method and path|Contract|
|---|---|
|GET /status|Local health checks, node UUID, role, lifecycle, build, uptime, endpoint readiness flags, sample time and reason codes.|
|GET /cluster/status|Aggregate state, known leader and term, configured and reachable voters, majority, desired and ready replicas, revision drift, backend health and open incident counts.|
|GET /nodes/{id}/status|Last heartbeat age, received/durable/applied indices, replication delay, sync progress, memory, disk, AOF, client count, effective role and blocked reason.|
|GET /status/components|Individual states for engine, consensus, forwarding, journal, disk, control DB, telemetry, identity and notification workers. Include last success, duration and sanitized reason.|
|GET /events|Server-sent events with event ID, sequence, time, resource and change type. Resume with Last-Event-ID. Signal expired cursors and require a fresh snapshot.|
|GET /metrics|Prometheus exposition for a scoped scraper. Exclude secrets and unbounded labels.|
|GET /metrics/query|Allowlisted metric, cluster or node, start, end, aggregation and step. Limit to 2,000 points per series. Return gaps explicitly.|

Status GET returns 200 if a report can be constructed, even for an unhealthy cluster. Use 503 when no usable report can be produced. Include observedAt in UTC, ageMs, stale and reasons. Samples older than 15 s are stale. Preserve a last-known value with its timestamp but never certify current health from stale observations. An explicit current quorum failure is unavailable. Otherwise missing essential observations yield unknown, a working group with impaired redundancy or control services yields degraded, and a fully healthy group yields healthy.

Example GET /api/v1/cluster/status during a configuration database outage

```json
{
  "clusterId": "e089bb51-7cc7-4981-9a0b-9624454ad5de",
  "observedAt": "2026-12-14T10:00:00Z",
  "ageMs": 350,
  "stale": false,
  "status": "degraded",
  "leaderId": "bd960849-5157-46c7-94a7-59af19d18979",
  "term": 42,
  "voters": {"configured": 3, "reachable": 3, "required": 2},
  "replicas": {"desired": 2, "ready": 2},
  "revisionDrift": null,
  "writeAvailable": true,
  "controlDb": "unavailable",
  "openIncidents": {"critical": 0, "warning": 1},
  "reasons": ["CONTROL_DB_UNREACHABLE"]
}
```

**API conventions.** TLS, JSON and opaque cursor pagination with default 50 and maximum 100 items. Return request ID and UTC time. Use 201 for creation, 202 with a job URL for asynchronous work, 204 for empty success. Errors use application/problem+json with type, title, status, code, requestId and optional field errors. Use 400 for malformed requests, 401 for invalid credentials, 403 for denied actions, 404 for missing resources, 409 for revision or state conflicts, 422 for invalid fields, 428 for missing required revisions, 429 with Retry-After for throttling and 503 for unavailable dependencies. Require If-Match for edits. Use Idempotency-Key for job submissions and side-effecting creates. Retain principal, route, payload hash and result reference for 24 h. Never cache plaintext credentials in this record. Reuse with changed content returns 409. Default limit per identity and cluster is 120 reads and 30 mutations per minute with separate probe and scraper budgets.

### 5.2. Management users and access · R14

Provide a Users and Access section in Svelte with search, filtering, invitation, role assignment, session review, service accounts and audit history. Keep management identities, node certificates and Trove AUTH users in separate namespaces. No management role implicitly grants permission to read key values or invoke Trove commands.

|Role|Default permissions within assigned clusters|
|---|---|
|Viewer|Read topology, status, dashboards and incidents.|
|Operator|Viewer plus permitted maintenance, incident acknowledgment, bounded silences and lifecycle retries.|
|Cluster admin|Operator plus configuration, membership, alert rules, channels and cluster-scoped role assignments within delegated limits.|
|Identity admin|Manage users, groups, authentication policies and service credentials within delegated scope. No implicit infrastructure mutation.|
|Auditor|Read redacted audit, policy history and incident transitions.|
|Scraper|Read metrics only. Grant status.read separately when needed.|

Use allowlisted permission sets and explicit cluster bindings. Resolve effective access from direct grants and mapped groups with default deny. No actor may grant permissions outside its delegation or approve its own elevation. Protect the last active administrative recovery path transactionally. Revalidate sensitive actions with recent MFA. Reject cross-cluster identifiers even if guessed. Record the effective actor for automated actions.

**Account lifecycle.** First installation uses a single-use, short-lived bootstrap secret on a protected setup channel. Create the first identity administrator, enroll MFA and invalidate setup access. Support invited, active, locked, disabled and archived states. Normalize login identifiers, verify email before activation, keep immutable internal IDs, and never silently link accounts by email alone. Invitations expire after 24 hours. Disablement, deletion, role reduction or password reset revokes affected sessions and refresh credentials across nodes within 5 seconds. Archive deleted accounts while retaining audit attribution according to policy.

**Authentication.** Prefer OIDC with issuer and subject binding, authorization code flow with PKCE and verified MFA claims for privileged users. Optional local accounts support password change, recovery, TOTP and one-use recovery codes. Require at least 15 characters for local passwords, accept at least 64, block compromised choices and store salted Argon2id hashes with versioned costs. Throttle by account and source, introduce progressive delay after five failed attempts in 15 minutes and notify on suspicious activity. Return generic login and recovery responses. Store only token digests. Reset links expire after 15 minutes and work once. OIDC passwords and recovery remain with the identity provider.

**Session and automation controls.** Browser sessions use Secure, HttpOnly, SameSite cookies, CSRF protection, 30 min idle and 12 h absolute limits. Rotate session IDs after login or privilege changes. Expose self-service session listing, logout and logout-all. Service accounts use named owners, explicit scopes, expiration up to 90 days, show-once credentials, overlapping rotation and immediate revocation. Never allow interactive login with service tokens. During loss of access to authoritative revocation state, fail closed for mutations immediately and for ordinary authenticated access after a maximum 5 s validity window. Preserve minimal private probes and separately provisioned read-only local diagnostics through pinned monitoring identities. Established Trove ACL sessions follow the data-plane policy independently.

|API under /api/v1|Purpose|
|---|---|
|POST /auth/login, /auth/mfa/verify, /auth/logout, /auth/logout-all|Local login, challenge and session termination.|
|GET /auth/oidc/start, /auth/oidc/callback, /me, /me/sessions|Federation and session review.|
|POST /auth/recovery, /auth/reset, /me/password, /me/mfa/enroll, /me/mfa/confirm|Recovery and personal security. DELETE /me/sessions/{id} ends a selected session.|
|GET /users, POST /users, GET/PATCH/DELETE /users/{id}|List, invite, inspect, edit and archive accounts. POST /invitations/accept consumes an invitation.|
|POST /users/{id}/actions|Resend invitation, lock, unlock, disable, enable, reset MFA or revoke sessions with reason.|
|GET /roles, GET /permissions, GET/PUT /users/{id}/bindings, GET/PUT /groups/{id}/bindings|Inspect role definitions and manage scoped assignments with revision checks.|
|GET/POST /service-accounts, POST /service-accounts/{id}/tokens, DELETE /service-accounts/{id}/tokens/{tokenId}|Provision, rotate and revoke machine credentials.|

Persist users, external identities, groups, bindings, sessions, challenges, invite and reset digests, service accounts and token metadata in the chosen backend. Enforce uniqueness and transactional state transitions on all three adapters. Audit authentication outcomes, administrative changes and session revocations without passwords, tokens, TOTP seeds or recovery codes.

### 5.3. Monitoring, thresholds and alerts · R15

Ship built-in monitoring that works without an external dashboard. Export Prometheus metrics and optionally route incidents through Alertmanager. Svelte provides fleet and node views, time range selection, comparison, annotations for deployments and failovers, rule previews, active incidents, notification history and links to operational procedures.

Collect CPU, RSS, configured memory usage, fragmentation, connections, rejected connections, ops/s, error rates, cache hits and misses, network throughput, latency histograms by command family and route, Lua busy time, expiry debt, lazy-free backlog, evictions, replication lag, vote availability, elections, AOF growth, sync latency, rewrite progress, storage capacity, backup age, configuration drift, onboarding, certificate lifetime, authentication failures and delivery queue health. Exclude raw keys, user identifiers, script bodies and uncontrolled label values.

Capture local samples every 5 s and evaluate every 5 s. Critical consensus, integrity, identity and storage events also trigger immediate evaluation. Use bounded local time-series storage separate from the data journal. Default retention is 24 h at 5 s, 30 days at 1 min and 90 days at 1 h with a configurable 2 GiB per-node cap. Evict oldest detail first and report retention gaps. Aggregate histograms before calculating percentiles. Do not average percentiles. Keep rules, recipients, silences, incident transitions and notification attempts in the coordination backend with a proposed 90-day incident history.

#### Proposed initial alert templates

Unless noted, fire when the signal is at or above the boundary continuously for the stated duration. A dash disables that severity. Immediate rules fire on confirmed events. Where a row gives only a duration, it is the hold time for the named condition. The missing telemetry and notification age rows use elapsed time directly. Recovery requires the clear condition continuously for 60 s unless manual verification is specified. These are starting values for qualification, not measured production limits.

|Signal and scope|Warning|Critical|Clear condition or first action|
|---|---|---|---|
|Reachable voters below majority|—|Immediate|Quorum restored and current-term barrier confirmed. Never auto-shrink.|
|No confirmed leader|5 s|15 s|Stable confirmed leader. Inspect elections.|
|Expected node unreachable|15 s|2 min|Fresh peer contact and healthy status. Exclude planned retirement.|
|Replica applied lag|1 s for 30 s|5 s for 30 s|Below 0.5 s. Inspect disk and network.|
|Voting or replica capacity deficit|60 s|10 min|Desired healthy capacity restored.|
|Join without progress|10 min|20 min|Progress resumes or job ends successfully.|
|Duplicate identity or committed divergence|—|Immediate|Verified remediation and manual closure. Preserve evidence.|
|Memory used against configured budget|80% for 5 min|90% for 1 min|Below 75%. Check eviction and pinned bytes.|
|Disk used on data volume|80% for 2 min|95% immediate|Below 75%. Check retention pins and compaction.|
|CPU across allocated cores|80% for 5 min|95% for 2 min|Below 70%. Inspect hot commands and background tasks.|
|Active clients against configured limit|80% for 2 min|95% for 30 s|Below 75%. Inspect client pools.|
|Direct / forwarded p99 over 1 min|10 / 15 ms for 3 min|25 / 40 ms for 1 min|Below 8 / 12 ms. Require 100 samples per route.|
|Server-side error ratio over 1 min|1% for 2 min|5% for 1 min|Below 0.5%. Exclude expected client errors and require 100 requests.|
|Oldest overdue key|5 s for 30 s|30 s for 30 s|Below 2 s. Inspect expiry budget and queue.|
|AOF fsync p99 over 1 min|10 ms for 2 min|50 ms for 30 s|Below 5 ms. Check storage latency.|
|Failed durable append or sync|—|Immediate|Healthy storage and verified catch-up before closure.|
|Configuration DB unreachable|15 s|2 min|Successful connection and revision reconciliation.|
|Desired and applied revision mismatch|30 s|5 min|Matching hashes on all expected nodes.|
|Clock offset, absolute|100 ms for 1 min|250 ms immediate|Below 75 ms. Verify time synchronization.|
|Certificate remaining lifetime|≤30 days|≤7 days|More than 30 days after rotation.|
|Backup age relative to scheduled interval|>1.25×|>2×|Verified recent backup. Only when scheduled.|
|Missing telemetry|15 s|60 s|Fresh valid samples for 60 s.|
|Oldest pending notification|1 min|5 min|Queue drains or oldest pending age below 30 s.|

**Rule editor.** Define stable rule ID, revision, scope, metric, units, aggregation window, minimum sample count, comparison, warning and critical thresholds, hold time, recovery threshold and duration, severity, owner, channels, repeats and runbook URL. Apply node override before cluster override before system default. Show inherited values and effective rules. Validate ordering for rising and falling signals, reject incompatible units and preview changes against historical samples. Keep mandatory safety events visible. Edits and silences never modify consensus, fencing, admission, eviction or disk-protection logic.

**Incident state.** Normal becomes pending at the first breach, firing after continuous hold, recovering on clear and resolved after sustained recovery. A breach interrupted before hold resets pending. A renewed breach while recovering reopens the same active incident. Critical supersedes warning for the same fingerprint. Downgrade only after the critical breach has ceased for 60 s while the warning persists. Missing data interrupts pending timers for rules that depend on the absent signal, never resolves a firing incident, and creates a telemetry incident. Show insufficient samples separately from missing data. Deduplicate by cluster, rule and affected resource. Record rule revision and observed values. Acknowledgment assigns an owner and stops repeats until its expiry, but allows escalation. Silences require scope, reason, author and end time, default maximum 24 h. Keep evaluating and recording during silence. Notify upon expiry if still firing.

**Delivery.** Default routes are console and configured SMTP email for warnings, plus signed HTTPS webhooks for critical events. Allow Slack, Teams or a central Alertmanager through configured adapters. Deliver the first unsilenced critical event to the local dispatch queue within 5 s and attempt delivery within 10 s when the destination is reachable. Group related warnings for 30 s. Repeat unacknowledged warnings hourly and critical incidents every 15 min. Escalate unacknowledged critical incidents to the secondary route after 10 min. Send one logical recovery notification to routes that received a firing event. Include event ID, severity, affected resource, timestamp, observed value, threshold, duration and console link. Redact data and secrets.

Use a durable outbox, unique transition and destination IDs, expiring dispatcher claims and at-least-once delivery. Receivers deduplicate by event ID. Enforce approved destinations, TLS, restricted network egress, timestamped HMAC signatures and secret references. Retry transient failures after 10 s, 30 s, 2 min, 5 min and 15 min with jitter and respect Retry-After. Stop on permanent errors, retain failed deliveries for inspection and allow audited retry. Prevent recursive delivery alerts. When the DB is down, continue cached rules, spool locally and use an independent fallback destination for critical incidents. Reconcile on recovery. Isolated dispatchers may duplicate notifications. An independent external probe is required to detect a total cluster outage when no node can emit events.

|API under /api/v1|Behavior|
|---|---|
|GET/POST /alert-rules, GET/PATCH/DELETE /alert-rules/{id}, POST /alert-rules/preview|Manage versioned rule overrides and simulate against history without sending.|
|GET /alerts, GET /alerts/{id}, POST /alerts/{id}/acknowledge, POST /alerts/{id}/close|Filter by severity, resource, time and state. Restrict manual closure to authorized verified remediation.|
|GET/POST /silences, DELETE /silences/{id}|Schedule, inspect or end bounded suppressions.|
|GET/POST /notification-channels, PATCH/DELETE /notification-channels/{id}, POST /notification-channels/{id}/test|Manage redacted destinations and send labeled test events on explicit request.|
|GET /deliveries, POST /deliveries/{id}/retry|Show attempts, sanitized response class, next retry and final outcome.|

**Release exercise.** On each supported backend, use a virtual clock to test thresholds at, below and above boundaries, recovery, missing data and maintenance. Inject a network partition, control DB outage, disk pressure, slow follower, expired session, unavailable mail relay and failed webhook. Verify probe behavior, scope isolation, incident state and recovery evidence. Simulate total outage with an external monitor. No live paging destinations are required for qualification.


## 6. Qualification plan

All numerical limits are **proposed engineering targets**. Validate them during development. Measure with three Linux voters, each 8 dedicated vCPU, 32 GiB RAM, local power-loss-protected NVMe, 10 GbE, inter-node RTT at most 1 ms, synchronized clocks and separate load generators. Record CPU model, filesystem, sync latency, kernel, build, TLS, backend and client versions. Retest separately across availability zones.

|Gate|Method and pass condition|
|---|---|
|Steady load|Preload 1 million 1 KiB values. Warm up 5 min, measure 30 min with 256 clients, pipeline 1, 80% GET and 20% SET uniformly distributed. Strict mode sustains 20k operations/s, direct p99 ≤10 ms, forwarded p99 ≤15 ms, zero unexpected errors. Report p50/p95/p99.9 and saturation curves.|
|Expiration storm|Expire 1 million 256-byte keys together over a 10k ops/s background workload. No expired GET succeeds after the deadline. Unlink 99% within 5 s and 100% within 30 s. Background p99 ≤2× baseline.|
|Failover|100 trials per run, 50 ms probe interval from a surviving endpoint. From primary kill to first confirmed new write p95 ≤8 s, max ≤15 s. Retain client histories, verify acknowledged effects and classify ambiguous replies.|
|Replication and compaction|Under steady load measure applied lag p99 ≤1 s for healthy followers. Rewrite with at least 70% obsolete journal bytes and no pins. Reclaim ≥80% of eligible bytes within 60 s after publish and keep p99 ≤2× baseline.|
|Recovery|For a 10 GiB checkpoint plus 512 MiB tail, cold local replay ≤180 s on test hardware. Verify logical digest at same index and time. Measure peer catch-up separately.|
|Soak|72 h at 60% of measured sustainable throughput, fixed live set, repeated expiry and rewrite. No crash, unexplained replication drift or increasing backlog. Final 6 h median RSS within 10% of first post-warmup 6 h.|
|Security and release|No unresolved critical or high security findings. Signed packages, dependency inventory, restore drill and direct/proxy conformance evidence required.|

**Test evidence.** Save target digest, settings, seed, topology, packet schedule, crash position, client history, term and index, state digest, metric series and verdict per criterion. Use deterministic clocks for TTL checks. Test disconnects before send, after append, after commit and during reply. Check linearizability on the strict subset with a history checker that permits unknown outcomes. Compare unordered replies by semantics. Never mask a data discrepancy as a timing tolerance.

**Cutover.** Inventory production commands, scripts, data types and peak load. Rehearse with anonymized fixtures and shadow reads. Freeze source writes, drain in-flight requests, export consistent values with absolute deadlines and required metadata, verify counts and digests, switch endpoints and canary writes, then reopen traffic. Keep source isolated. For rollback freeze target, reconcile changes since cutover including deletes, validate and switch back. Never enable dual writers. Pub/Sub delivery and live sessions cannot be restored from disk.

## 7. Delivery sequence and decisions

|Milestone|Exit gate|
|---|---|
|A · Foundation|Single-node vertical slice, oracle, fault runner, trusted bootstrap, strings, expiry and crash replay. No HA claim.|
|B · HA preview|API and probes, identity bootstrap, core RBAC, metrics, unattended trusted join and rejoin, three PostgreSQL-coordinated nodes, quorum durability, forwarding, transactions, Lua core, recovery and fleet view. Publish remaining gaps.|
|C · Production candidate|All A–C criteria, declared standalone profile tests, backend suites, user and service account administration, alert fault drills, managed voter limits, replacement and retirement drills, migration and operational gates. Limit release labels to demonstrated behavior.|
|D · Extensions|Certify newer and external interoperability surfaces separately. Optional cache mode requires independent approval and fault evidence.|

**Dependencies.** Freeze the command contract before claiming coverage. Build the journal and simulated storage before enabling automatic elections. Prove election safety before enabling transparent failover. Complete ACL enforcement before exposing scripts and administrative workflows. Console work can begin against API fixtures. Treat the following backlog as feature-level planning, with test expansion driven by the inventory.

**Open decisions for product review.** Confirm the target patch and any newer Redis family required at first deployment, whether native modules or external Redis replication are mandatory at launch, maximum dataset and voter count, allowed latency across zones, retention and backup objectives, and whether operators need an offline identity provider. Defaults above allow prototyping while these are decided.

## 8. Reference material

Use the pinned runtime as the acceptance oracle. Current documentation may describe later behavior. These sources inform the compatibility requirements. The proposed consensus, benchmarks and management model are product decisions.

- [Redis protocol](https://redis.io/docs/latest/develop/reference/protocol-spec/) and [command catalog](https://redis.io/docs/latest/commands/)
- [Redis Lua scripting](https://redis.io/docs/latest/develop/programmability/eval-intro/) and [Lua API](https://redis.io/docs/latest/develop/programmability/lua-api/)
- [Redis replication](https://redis.io/docs/latest/operate/oss_and_stack/management/replication/), [Sentinel](https://redis.io/docs/latest/operate/oss_and_stack/management/sentinel/) and [Valkey replication](https://valkey.io/topics/replication/)
- [Redis persistence](https://redis.io/docs/latest/operate/oss_and_stack/management/persistence/) and [EXPIRE](https://redis.io/docs/latest/commands/expire/)
- [Raft consensus paper](https://raft.github.io/raft.pdf)


- [Kubernetes probe semantics](https://kubernetes.io/docs/concepts/workloads/pods/probes/), [OWASP authentication guidance](https://cheatsheetseries.owasp.org/cheatsheets/Authentication_Cheat_Sheet.html) and [Prometheus Alertmanager](https://prometheus.io/docs/alerting/latest/alertmanager/)

## 9. Traceability and implementation backlog

16 epics · 91 features · 91 user stories · 273 tasks · 182 acceptance criteria · 546 task-to-criterion mappings. The CSV has one row per task–criterion relationship. Count distinct IDs when estimating work. Each feature has one outcome story. Each implementation task and its verification task must satisfy both criteria.

|Epic|Requirements served|Stories|Accountable team|
|---|---|---|---|
|E01 · Foundation and compatibility|R01 R03 R07 R09 R11|US001–US004|Platform|
|E02 · Client sessions and access|R01 R02 R06|US005–US008|Protocol|
|E03 · Data structures and commands|R01 R07 R08|US009–US014|Engine|
|E04 · Transactions and messaging|R01 R06 R10|US015–US018|Engine|
|E05 · Lua and Functions|R01 R02 R07|US019–US022|Runtime|
|E06 · Local durability and recovery|R03 R07 R09|US023–US026|Storage|
|E07 · Expiration and memory|R01 R07 R08 R09|US027–US030|Engine|
|E08 · Configuration and discovery|R04 R05 R09|US031–US034|Control|
|E09 · Replication and promotion|R03 R09 R04|US035–US040|Consensus|
|E10 · Transparent routing|R01 R02 R03 R06 R09|US041–US044|Protocol|
|E11 · Embedded management|R03 R04 R07 R08 R10 R11|US045–US049|Console|
|E12 · Qualification and operations|R01 R02 R03 R04 R05 R06 R07 R08 R09 R10|US050–US055|Quality|
|E13 · Automated node lifecycle|R03 R04 R05 R06 R07 R09 R10 R11 R12|US056–US067|Platform|
|E14 · Management API and health checks|R03 R04 R06 R07 R10 R12 R13|US068–US075|Platform|
|E15 · Management users and roles|R01 R04 R10 R14|US076–US083|Identity|
|E16 · Monitoring, thresholds and alerts|R03 R04 R07 R08 R10 R12 R15|US084–US091|Reliability|

**Definition of done.** Reviewed implementation, repeatable tests for each criterion, error handling, metrics, operator or client documentation, and linked evidence. A failed criterion blocks the story. The initial state of every task is planned.

## E01 · Foundation and compatibility

R01 R03 R07 R09 R11 · Platform

### F001 · Reference contract · Milestone A · R01

**US001** As a client maintainer, I want to know exactly which behaviors are supported.

- **T001.1** Pin Redis 7.2 patch, image digest and configuration.
- **T001.2** Generate inventory from COMMAND DOCS and command metadata.
- **T001.3** Automate both acceptance cases for reference contract and retain pass/fail evidence.

- **AC001.1** Each command and subcommand has an owner, mode, flags, version and test IDs.
- **AC001.2** Deleting one inventory entry fails CI and produces a named gap.

### F002 · Differential runner · Milestone A · R01

**US002** As a QA engineer, I want to compare identical requests on both engines.

- **T002.1** Build seeded dual-server transcript runner.
- **T002.2** Normalize only approved volatile fields and unordered replies.
- **T002.3** Automate both acceptance cases for differential runner and retain pass/fail evidence.

- **AC002.1** Three runs of a fixed seed produce the same verdict and retain raw frames.
- **AC002.2** An injected null versus empty-string mismatch fails with a minimal reproducer.

### F003 · Rust distribution · Milestone A · R11

**US003** As an operator, I want to install a self-contained node.

- **T003.1** Create Cargo workspace and versioned crate boundaries.
- **T003.2** Bundle Svelte assets and publish signed Linux packages.
- **T003.3** Automate both acceptance cases for rust distribution and retain pass/fail evidence.

- **AC003.1** Clean x86_64 and ARM64 hosts start without Node.js or internet access.
- **AC003.2** Tampered package fails verification and an invalid bootstrap fails before bind.

### F004 · Fault simulation · Milestone A · R03 R07 R09

**US004** As a reliability engineer, I want to replay timing failures.

- **T004.1** Inject disk, clock and network traits.
- **T004.2** Record schedules and assert commit invariants.
- **T004.3** Automate both acceptance cases for fault simulation and retain pass/fail evidence.

- **AC004.1** Replaying a seed reproduces its log and election decisions.
- **AC004.2** A synthetic pair of conflicting commits at one index trips the invariant checker.

## E02 · Client sessions and access

R01 R02 R06 · Protocol

### F005 · RESP transport · Milestone A · R01

**US005** As an application developer, I want to use binary-safe clients.

- **T005.1** Implement bounded incremental RESP2/3 decoding and HELLO.
- **T005.2** Encode typed replies and ordered pipelines with backpressure.
- **T005.3** Automate both acceptance cases for resp transport and retain pass/fail evidence.

- **AC005.1** Fragmented frames with NUL bytes, nulls and nested aggregates match the oracle.
- **AC005.2** An oversized frame closes only its connection and memory stays within configured buffers.

### F006 · Authentication and ACL · Milestone A · R01 R02 R06

**US006** As a security admin, I want to restrict data and command access.

- **T006.1** Implement users, selectors, categories, key and channel patterns.
- **T006.2** Enforce permissions on direct, nested and forwarded operations.
- **T006.3** Automate both acceptance cases for authentication and acl and retain pass/fail evidence.

- **AC006.1** A permitted user reads its prefix but cross-prefix MGET returns NOPERM without values.
- **AC006.2** Revocation blocks subsequent commands on existing sessions including Lua and EXEC per policy.

### F007 · Session controls · Milestone B · R01 R06

**US007** As a client maintainer, I want to preserve per-connection settings.

- **T007.1** Implement SELECT, CLIENT, RESET, QUIT and protocol changes.
- **T007.2** Isolate names, reply modes and logical DB selection.
- **T007.3** Automate both acceptance cases for session controls and retain pass/fail evidence.

- **AC007.1** Two simultaneous connections using the same key in different DBs see only their own values.
- **AC007.2** Resetting or closing one session never changes its neighbor's state.

### F008 · Tracking and pushes · Milestone C · R01 R06

**US008** As a cache developer, I want to invalidate local caches.

- **T008.1** Implement tracking modes, prefixes and redirects.
- **T008.2** Schedule RESP3 pushes and RESP2 redirect messages.
- **T008.3** Automate both acceptance cases for tracking and pushes and retain pass/fail evidence.

- **AC008.1** A tracked key change invalidates the right client exactly as in the reference transcript.
- **AC008.2** Disconnecting the redirect target produces the expected broken-redirect behavior.

## E03 · Data structures and commands

R01 R07 R08 · Engine

### F009 · Keyspace and strings · Milestone A · R01 R08

**US009** As a developer, I want to store counters and binary values.

- **T009.1** Build ordered mutation executor, dictionary and expiry metadata.
- **T009.2** Implement string, generic key, multi-key and database operations.
- **T009.3** Automate both acceptance cases for keyspace and strings and retain pass/fail evidence.

- **AC009.1** SET NX PX, GETDEL, RENAME and COPY match replies, values and TTLs on both paths.
- **AC009.2** Overflowing INCR and failed MSETNX leave original values intact.

### F010 · Collections · Milestone B · R01

**US010** As a developer, I want to operate on lists, hashes and sets.

- **T010.1** Implement indexed list, hash and set mutations.
- **T010.2** Add scans, random sampling and multi-key set operations.
- **T010.3** Automate both acceptance cases for collections and retain pass/fail evidence.

- **AC010.1** Seeded command sequences match final contents and ordered replies across encoding transitions.
- **AC010.2** Wrong types, missing elements and removal of last members match the reference.

### F011 · Scores and geography · Milestone B · R01

**US011** As a developer, I want to query ranked and spatial data.

- **T011.1** Implement sorted-set score and lexicographic indexes.
- **T011.2** Add GEO conversion, radius queries and store variants.
- **T011.3** Automate both acceptance cases for scores and geography and retain pass/fail evidence.

- **AC011.1** Equal scores sort by binary member and boundary ranges match the oracle.
- **AC011.2** Invalid coordinates and NaN writes return expected errors without index changes.

### F012 · Compact structures · Milestone C · R01

**US012** As an analytics developer, I want to use bitmaps and approximate counts.

- **T012.1** Implement BITFIELD, BITOP, bit ranges and overflow modes.
- **T012.2** Implement HyperLogLog encoding and merge semantics.
- **T012.3** Automate both acceptance cases for compact structures and retain pass/fail evidence.

- **AC012.1** Signed bitfields wrap, saturate and fail as specified by each operation.
- **AC012.2** Fixed PFADD and PFMERGE fixtures match reference counts and invalid input errors.

### F013 · Streams and groups · Milestone C · R01 R07

**US013** As a queue developer, I want to recover unacknowledged work.

- **T013.1** Implement stream IDs, trimming, groups and pending indexes.
- **T013.2** Persist delivery counters, claims and acknowledgements.
- **T013.3** Automate both acceptance cases for streams and groups and retain pass/fail evidence.

- **AC013.1** After restart XPENDING lists the original unacked IDs and owners.
- **AC013.2** XAUTOCLAIM, XACK and trimming produce expected pending state and next cursor.

### F014 · Command coverage closure · Milestone C · R01

**US014** As a release engineer, I want to detect missing operational commands.

- **T014.1** Implement remaining SORT, object, scan, diagnostics and admin families.
- **T014.2** Map each infrastructure command to its supported deployment profile.
- **T014.3** Automate both acceptance cases for command coverage closure and retain pass/fail evidence.

- **AC014.1** Every inventory row has positive, boundary and negative evidence or a published incompatibility.
- **AC014.2** An unsupported administrative operation never returns a simulated success.

## E04 · Transactions and messaging

R01 R06 R10 · Engine

### F015 · Optimistic transactions · Milestone B · R01 R06

**US015** As an application developer, I want to update related keys safely.

- **T015.1** Implement WATCH versions, MULTI queues, DISCARD and EXEC.
- **T015.2** Distinguish queue errors, WATCH abort and runtime errors.
- **T015.3** Automate both acceptance cases for optimistic transactions and retain pass/fail evidence.

- **AC015.1** Concurrent modification or expiry of a watched key aborts EXEC with reference null reply.
- **AC015.2** An EXEC runtime error preserves other successful operations in order after recovery.

### F016 · Blocking commands · Milestone B · R01 R06

**US016** As a queue consumer, I want to wait for items without busy polling.

- **T016.1** Register FIFO waiters with monotonic deadlines.
- **T016.2** Handle wakeup, cancellation and blocked stream reads.
- **T016.3** Automate both acceptance cases for blocking commands and retain pass/fail evidence.

- **AC016.1** Two consumers and one pushed item produce exactly one successful pop.
- **AC016.2** Timeout and disconnect free waiters and a later push remains available.

### F017 · Pub/Sub · Milestone C · R01 R06

**US017** As a subscriber, I want to receive messages through any node.

- **T017.1** Implement direct, pattern and supported shard subscriptions.
- **T017.2** Route fan-out with bounded per-client queues.
- **T017.3** Automate both acceptance cases for pub/sub and retain pass/fail evidence.

- **AC017.1** Two nodes deliver the reference number of messages for overlapping subscriptions.
- **AC017.2** Slow subscriber is disconnected at its hard limit while other subscribers continue.

### F018 · Notifications and diagnostics · Milestone C · R01 R10

**US018** As an operator, I want to inspect activity safely.

- **T018.1** Emit configured keyspace events at committed visibility.
- **T018.2** Implement INFO, SLOWLOG, latency and restricted MONITOR.
- **T018.3** Automate both acceptance cases for notifications and diagnostics and retain pass/fail evidence.

- **AC018.1** With notifications enabled a committed delete emits the expected channel and payload.
- **AC018.2** Disabled events stay silent and diagnostic access fails for unauthorized users.

## E05 · Lua and Functions

R01 R02 R07 · Runtime

### F019 · Lua runtime · Milestone B · R01 R02

**US019** As a script author, I want to run existing Redis Lua scripts.

- **T019.1** Embed sandboxed Lua 5.1-compatible runtime and supported libraries.
- **T019.2** Bridge KEYS, ARGV, redis.call, pcall, flags and RESP conversion.
- **T019.3** Automate both acceptance cases for lua runtime and retain pass/fail evidence.

- **AC019.1** Nested arrays, binary strings, booleans, errors and redis.setresp match golden transcripts.
- **AC019.2** Unpermitted host libraries and writes from EVAL_RO fail without host side effects.

### F020 · Script lifecycle · Milestone B · R01 R02

**US020** As a client developer, I want to reuse and reload scripts.

- **T020.1** Implement EVALSHA variants, SCRIPT LOAD, EXISTS and FLUSH.
- **T020.2** Scope cache to execution node and implement NOSCRIPT recovery tests.
- **T020.3** Automate both acceptance cases for script lifecycle and retain pass/fail evidence.

- **AC020.1** Loading then invoking by SHA gives identical output to direct EVAL.
- **AC020.2** Flush removes the digest and a client reload succeeds after NOSCRIPT.

### F021 · Atomic effects · Milestone B · R02 R07

**US021** As an application developer, I want to avoid interleaving during scripts.

- **T021.1** Stage ordered effects and isolate script reads.
- **T021.2** Commit effects and runtime result as a single ordered batch.
- **T021.3** Automate both acceptance cases for atomic effects and retain pass/fail evidence.

- **AC021.1** Concurrent observers see only the before or after state of a two-key script.
- **AC021.2** A write followed by a Lua error survives replay exactly once and no replica reruns Lua.

### F022 · Functions and busy handling · Milestone C · R01 R02

**US022** As an operator, I want to manage reusable functions and long calls.

- **T022.1** Implement FUNCTION lifecycle, FCALL variants and persisted libraries.
- **T022.2** Add instruction hooks, BUSY handling and kill eligibility.
- **T022.3** Automate both acceptance cases for functions and busy handling and retain pass/fail evidence.

- **AC022.1** Loaded functions survive restart, failover and dump/restore with equivalent results.
- **AC022.2** A read-only loop can be killed while an already-writing script rejects unsafe kill.

## E06 · Local durability and recovery

R03 R07 R09 · Storage

### F023 · Append-only journal · Milestone A · R03 R07

**US023** As an operator, I want to recover ordered mutations.

- **T023.1** Encode length, version, term, index, batch, checksum and absolute deadlines.
- **T023.2** Implement group sync and persisted commit boundaries.
- **T023.3** Automate both acceptance cases for append-only journal and retain pass/fail evidence.

- **AC023.1** A strict acknowledged batch survives process termination and power-loss simulation on a surviving quorum.
- **AC023.2** An incomplete transaction is never applied as a prefix.

### F024 · Startup validation · Milestone B · R07 R09

**US024** As an operator, I want to diagnose damaged files.

- **T024.1** Verify manifest, snapshot, sequence and checksums before serving.
- **T024.2** Implement tail repair, quarantine and peer recovery.
- **T024.3** Automate both acceptance cases for startup validation and retain pass/fail evidence.

- **AC024.1** An incomplete uncommitted tail is archived and removed with an audit event.
- **AC024.2** A checksum error inside committed history blocks readiness until verified repair.

### F025 · Online compaction · Milestone B · R07

**US025** As an operator, I want to bound disk growth under churn.

- **T025.1** Create a consistent base at committed index and rotate live deltas.
- **T025.2** Publish fsynced manifest atomically and garbage-collect unpinned segments.
- **T025.3** Automate both acceptance cases for online compaction and retain pass/fail evidence.

- **AC025.1** After 10 overwrites per key and forced rewrite, logical digest and TTLs match pre-rewrite state plus deltas.
- **AC025.2** Crashes at each publish step recover either valid generation without missing acknowledged writes.

### F026 · Backup and restore · Milestone C · R07

**US026** As a backup admin, I want to recover a cluster in isolation.

- **T026.1** Export encrypted checkpoint, deltas, metadata and integrity manifest.
- **T026.2** Build offline restore and new-cluster bootstrap procedure.
- **T026.3** Automate both acceptance cases for backup and restore and retain pass/fail evidence.

- **AC026.1** A clean restore matches counts, value digests, functions and absolute expiry at the restore cutoff.
- **AC026.2** A missing delta or wrong key blocks activation without modifying the running cluster.

## E07 · Expiration and memory

R01 R07 R08 R09 · Engine

### F027 · Logical expiration · Milestone A · R01 R08

**US027** As a developer, I want to avoid reading expired values.

- **T027.1** Store absolute millisecond deadlines and implement TTL command options.
- **T027.2** Check visibility on access and persist primary-generated expiry effects.
- **T027.3** Automate both acceptance cases for logical expiration and retain pass/fail evidence.

- **AC027.1** At deadline plus 1 ms GET is absent and PTTL returns -2, while persistent keys return -1.
- **AC027.2** Updating an expiry invalidates an older timer and PERSIST prevents that timer deleting the value.

### F028 · Active pruning · Milestone B · R08

**US028** As an operator, I want to clear expired cold keys automatically.

- **T028.1** Build bounded deadline queues with generation checks.
- **T028.2** Adapt sweep budget to expiration debt and expose oldest overdue age.
- **T028.3** Automate both acceptance cases for active pruning and retain pass/fail evidence.

- **AC028.1** In the expiry benchmark 99% of due keys unlink within 5 seconds without reads.
- **AC028.2** A simultaneous renewal and sweep never deletes the renewed version.

### F029 · Reclamation and eviction · Milestone B · R01 R08

**US029** As an operator, I want to control memory pressure.

- **T029.1** Track live, pinned, queued-free and allocator memory separately.
- **T029.2** Implement lazy freeing, noeviction and reference eviction policies.
- **T029.3** Automate both acceptance cases for reclamation and eviction and retain pass/fail evidence.

- **AC029.1** UNLINK makes a large object invisible immediately and queued bytes drain after pins release.
- **AC029.2** Under volatile-ttl a persistent key survives and exhausted eligible keys produce OOM.

### F030 · Obsolete versions · Milestone C · R07 R08 R09

**US030** As a storage engineer, I want to reclaim tombstones safely.

- **T030.1** Track checkpoint, follower, backup and reader watermarks.
- **T030.2** Expire stale retention pins through explicit resnapshot rules.
- **T030.3** Automate both acceptance cases for obsolete versions and retain pass/fail evidence.

- **AC030.1** A pinned reader retains its version while new lookups see the replacement.
- **AC030.2** A follower behind the retention floor installs a checkpoint and cannot resurrect a delete.

## E08 · Configuration and discovery

R04 R05 R09 · Control

### F031 · PostgreSQL authority · Milestone A · R04 R09

**US031** As a cluster admin, I want to manage one desired configuration.

- **T031.1** Define schema, migrations, cluster UUID and revision checks.
- **T031.2** Implement transactional compare-and-swap and append-only audit.
- **T031.3** Automate both acceptance cases for postgresql authority and retain pass/fail evidence.

- **AC031.1** Two admins saving revision 7 produce one revision 8 and one conflict with diff.
- **AC031.2** Invalid settings leave active revision and desired state unchanged.

### F032 · Reconciliation · Milestone B · R04

**US032** As an operator, I want to see and correct configuration drift.

- **T032.1** Watch revisions with periodic polling fallback.
- **T032.2** Stage validation, activation, acknowledgements and compensating revisions.
- **T032.3** Automate both acceptance cases for reconciliation and retain pass/fail evidence.

- **AC032.1** All healthy nodes report the same applied hash within 10 seconds of a valid online update.
- **AC032.2** An offline node remains visibly pending and catches up before serving on return.

### F033 · Local discovery · Milestone B · R04 R05

**US033** As an installer, I want to find nearby nodes with little setup.

- **T033.1** Implement scoped multicast advertisements and database heartbeats.
- **T033.2** Add static seeds, identity verification and pending admission.
- **T033.3** Automate both acceptance cases for local discovery and retain pass/fail evidence.

- **AC033.1** Three same-subnet nodes appear once each within 15 seconds and multicast-disabled peers appear via registry.
- **AC033.2** A foreign cluster UUID or untrusted certificate cannot join or vote.

### F034 · Database adapters · Milestone C · R04

**US034** As a platform admin, I want to choose a coordination backend.

- **T034.1** Implement MariaDB transactions and MongoDB replica-set majority transactions.
- **T034.2** Run common revision, lease-free registry and recovery tests against all backends.
- **T034.3** Automate both acceptance cases for database adapters and retain pass/fail evidence.

- **AC034.1** All three backends pass concurrent CAS, failover, reconnect and audit tests.
- **AC034.2** A backend lacking required consistency rejects initialization and no silent fallback occurs.

## E09 · Replication and promotion

R03 R09 R04 · Consensus

### F035 · Replica bootstrap · Milestone B · R03

**US035** As an operator, I want to add replicas without downtime.

- **T035.1** Implement chunked checkpoint transfer with resumable verification.
- **T035.2** Stream ordered deltas and report received, durable and applied offsets.
- **T035.3** Automate both acceptance cases for replica bootstrap and retain pass/fail evidence.

- **AC035.1** Joining under writes reaches the primary digest at a common applied index.
- **AC035.2** A corrupted chunk is retried and the incomplete learner cannot vote or serve.

### F036 · Voting membership · Milestone B · R03 R04

**US036** As a cluster admin, I want to change the voter set safely.

- **T036.1** Persist identities, term, vote and membership in consensus log.
- **T036.2** Use joint consensus and serialize voter changes.
- **T036.3** Automate both acceptance cases for voting membership and retain pass/fail evidence.

- **AC036.1** Growing three voters to five requires majorities of both sets during transition.
- **AC036.2** Concurrent removals are serialized and no learner counts toward a majority.

### F037 · Automatic promotion · Milestone B · R03

**US037** As an operator, I want to restore service after primary failure.

- **T037.1** Implement randomized elections, freshness checks and durable votes.
- **T037.2** Commit current-term barrier and publish role observation.
- **T037.3** Automate both acceptance cases for automatic promotion and retain pass/fail evidence.

- **AC037.1** In 100 single-primary crashes a healthy majority elects one leader per term and meets the failover SLO.
- **AC037.2** One isolated voter in three cannot acknowledge a new strict mutation.

### F038 · Write fencing · Milestone B · R03 R09

**US038** As an application owner, I want to avoid split-brain acknowledgements.

- **T038.1** Gate strict successes on durable quorum and ordered apply.
- **T038.2** Require current-term quorum read barrier and step down on lost authority.
- **T038.3** Automate both acceptance cases for write fencing and retain pass/fail evidence.

- **AC038.1** A paused former leader cannot confirm a fresh read or new strict write after another wins.
- **AC038.2** A partition test with five voters permits progress only on the three-voter side.

### F039 · Rejoin and conflicts · Milestone C · R03 R09

**US039** As an operator, I want to resolve divergent histories automatically.

- **T039.1** Find the last matching term and index and archive losing suffix.
- **T039.2** Replace uncommitted divergence and verify checkpoint digests.
- **T039.3** Automate both acceptance cases for rejoin and conflicts and retain pass/fail evidence.

- **AC039.1** A returning former leader drops its uncommitted SET and converges to the elected history.
- **AC039.2** Conflicting committed hashes quarantine the node, raise a critical incident and prohibit automatic overwrite.

### F040 · Planned transfer · Milestone C · R03

**US040** As an operator, I want to perform rolling maintenance.

- **T040.1** Catch up target, drain admissions and request consensus transfer.
- **T040.2** Enforce version handshake and staged format activation.
- **T040.3** Automate both acceptance cases for planned transfer and retain pass/fail evidence.

- **AC040.1** Transferring to a caught-up voter preserves every successful strict write.
- **AC040.2** An incompatible or lagging target is rejected before the existing leader drains.

## E10 · Transparent routing

R01 R02 R03 R06 R09 · Protocol

### F041 · Any-node endpoint · Milestone B · R01 R06

**US041** As an application developer, I want to write through a replica with standard clients.

- **T041.1** Route entire sessions to leader with authenticated internal streams.
- **T041.2** Bound per-session queues and enforce single-hop forwarding.
- **T041.3** Automate both acceptance cases for any-node endpoint and retain pass/fail evidence.

- **AC041.1** An unmodified client on a follower runs SET then GET without MOVED or READONLY.
- **AC041.2** A stale route cannot create a forwarding loop and refreshes only before dispatch.

### F042 · Stateful forwarding · Milestone B · R01 R02 R06

**US042** As a transaction developer, I want to keep session semantics during proxying.

- **T042.1** Bind one upstream logical session per downstream session.
- **T042.2** Propagate identity, cancellation, DB selection and ordered replies.
- **T042.3** Automate both acceptance cases for stateful forwarding and retain pass/fail evidence.

- **AC042.1** WATCH, SELECT, MULTI, Lua and pipelined EXEC via replica match direct transcripts.
- **AC042.2** Loss of pinned upstream closes the client and no queued command moves to a different leader.

### F043 · Unknown outcomes · Milestone B · R06 R09

**US043** As a queue developer, I want to avoid accidental duplicate effects.

- **T043.1** Track unsent, sent, replied and ambiguous request states.
- **T043.2** Close ambiguous connections and count uncertain results.
- **T043.3** Automate both acceptance cases for unknown outcomes and retain pass/fail evidence.

- **AC043.1** Dropping the reply after committed INCR leaves a single increment with no proxy replay.
- **AC043.2** An unsent request may be rerouted once and expired queue entries never execute.

### F044 · Read policy and waits · Milestone C · R01 R03 R06

**US044** As a client maintainer, I want to select freshness and check durability.

- **T044.1** Expose separate opt-in stale read listener with lag guards.
- **T044.2** Map WAIT and WAITAOF to session offsets and actual peer acknowledgements.
- **T044.3** Automate both acceptance cases for read policy and waits and retain pass/fail evidence.

- **AC044.1** Default reads after a confirmed write observe it or a later committed value on every endpoint.
- **AC044.2** With one delayed replica the wait timeout returns actual counts and stale reads stop beyond the threshold.

## E11 · Embedded management

R03 R04 R07 R08 R10 R11 · Console

### F045 · Fleet overview · Milestone B · R03 R10 R11

**US045** As an on-call engineer, I want to identify the writer and unhealthy replicas.

- **T045.1** Build Svelte topology, quorum and lag views using typed Rust API.
- **T045.2** Stream versioned updates with reconnect and snapshot fallback.
- **T045.3** Automate both acceptance cases for fleet overview and retain pass/fail evidence.

- **AC045.1** A promotion refreshes roles and offsets within 3 seconds of observation.
- **AC045.2** After event loss the UI shows stale time and reloads a snapshot without duplicate nodes.

### F046 · Configuration editor · Milestone B · R04 R10 R11

**US046** As a cluster admin, I want to roll out validated changes.

- **T046.1** Build schema-driven forms with secret references and restart labels.
- **T046.2** Preview diffs, submit expected revision and display per-node status.
- **T046.3** Automate both acceptance cases for configuration editor and retain pass/fail evidence.

- **AC046.1** Saving a hot change shows desired and applied versions on each node.
- **AC046.2** An outdated browser receives a conflict and preserves unsaved edits without overwriting.

### F047 · Operations console · Milestone C · R03 R07 R10 R11

**US047** As an operator, I want to manage membership and storage safely.

- **T047.1** Expose admission, drain, transfer, compact, backup and restore validation jobs.
- **T047.2** Add impact preview, confirmations, job IDs and audit timeline.
- **T047.3** Automate both acceptance cases for operations console and retain pass/fail evidence.

- **AC047.1** A repeated request with the same idempotency key starts one job across a browser refresh.
- **AC047.2** A viewer cannot trigger operations via API and denied actions are recorded.

### F048 · Key explorer · Milestone C · R08 R10 R11

**US048** As a support engineer, I want to inspect key health within permissions.

- **T048.1** Provide cursor paging, type, TTL, size and masked previews.
- **T048.2** Apply byte caps, role checks, escaping and value access audit.
- **T048.3** Automate both acceptance cases for key explorer and retain pass/fail evidence.

- **AC048.1** A metadata-only role never receives value bytes even through direct API calls.
- **AC048.2** A binary value or HTML-like key renders safely and a page never exceeds its configured cap.

### F049 · Observability · Milestone C · R10 R11

**US049** As a reliability engineer, I want to investigate latency and resource pressure.

- **T049.1** Expose Prometheus metrics, structured logs and redacted diagnostics.
- **T049.2** Build Svelte charts and alert rules for lag, disk, churn and election failures.
- **T049.3** Automate both acceptance cases for observability and retain pass/fail evidence.

- **AC049.1** Induced fsync delay raises the disk alert and is visible separately from network latency.
- **AC049.2** Diagnostic archives contain no seeded passwords, script bodies or sample values.

## E12 · Qualification and operations

R01 R02 R03 R04 R05 R06 R07 R08 R09 R10 · Quality

### F050 · Trust boundaries · Milestone A · R04 R05 R10

**US050** As a security admin, I want to protect service interfaces.

- **T050.1** Separate listeners, mutual TLS identities and admin RBAC.
- **T050.2** Implement session expiry, CSRF controls, certificate reload and audit filtering.
- **T050.3** Automate both acceptance cases for trust boundaries and retain pass/fail evidence.

- **AC050.1** An expired peer certificate and a cross-origin mutation without CSRF proof are rejected.
- **AC050.2** Rotating through overlapping trust roots maintains quorum and retired credentials fail.

### F051 · Application qualification · Milestone C · R01 R02 R06

**US051** As an application owner, I want to migrate existing services confidently.

- **T051.1** Run StackExchange.Redis, redis-py, node-redis and redis-cli suites.
- **T051.2** Exercise distributed locks, cache invalidation, job queues and reconnects.
- **T051.3** Automate both acceptance cases for application qualification and retain pass/fail evidence.

- **AC051.1** Pinned client versions pass direct and forwarded tests with no application protocol changes.
- **AC051.2** An induced failure records ambiguous outcomes and no harness reports an unverified lock as held.

### F052 · Load and resilience · Milestone C · R03 R07 R08 R09

**US052** As a SRE, I want to size a production deployment.

- **T052.1** Automate mixed-load, expiration-storm, disk-full and partition scenarios.
- **T052.2** Run soak and linearizability checks with retained histories.
- **T052.3** Automate both acceptance cases for load and resilience and retain pass/fail evidence.

- **AC052.1** All proposed qualification thresholds pass on the documented hardware in three independent runs.
- **AC052.2** A missing acknowledged strict write or overlapping inconsistent read fails release immediately.

### F053 · Migration and rollback · Milestone C · R01 R07

**US053** As a database admin, I want to move data with an exit plan.

- **T053.1** Build type-aware import and export with TTL and function preservation.
- **T053.2** Rehearse quiesced cutover, reconciliation and reverse transfer.
- **T053.3** Automate both acceptance cases for migration and rollback and retain pass/fail evidence.

- **AC053.1** A mixed-type fixture including stream groups matches source digest and absolute deadlines at cutover.
- **AC053.2** A failed verification leaves source authoritative and post-cutover rollback reconciles target-only writes first.

### F054 · Extended compatibility · Milestone D · R01

**US054** As an integration owner, I want to account for Redis deployments beyond standalone.

- **T054.1** Inventory newer Redis releases, modules, file formats, cluster and Sentinel surfaces.
- **T054.2** Build separate certification suites and implement each approved delta.
- **T054.3** Automate both acceptance cases for extended compatibility and retain pass/fail evidence.

- **AC054.1** Each named profile has an exact version, inventory, interoperability fixtures and published results.
- **AC054.2** The release label cannot claim an unqualified full replacement while required profiles remain incomplete.

### F055 · Optional cache mode · Milestone D · R03 R09

**US055** As a cache owner, I want to trade acknowledged durability for throughput explicitly.

- **T055.1** Design a separate asynchronous data path with quorum-controlled leadership.
- **T055.2** Expose loss-window telemetry, enablement warning and reconciliation report.
- **T055.3** Automate both acceptance cases for optional cache mode and retain pass/fail evidence.

- **AC055.1** A forced crash before replication reports the lost test write in the external comparison harness.
- **AC055.2** Strict deployments cannot enter asynchronous mode via automatic fallback or an unconfirmed live edit.


## E13 · Automated node lifecycle

R03 R04 R05 R06 R07 R09 R10 R11 R12 · Platform

These stories use the policy and state transitions in section 3.1. Complete F031–F033 and F035–F038 before qualifying unattended joins. F064–F066 also require F039 and F040.

### F056 · Bootstrap and discovery · Milestone B · R04 R05 R12

**US056** As an installer, I want to start a node without a primary address.

- **T056.1** Resolve the bootstrap settings and pin the cluster UUID.
- **T056.2** Combine registry lookup and scoped discovery with jittered retry.
- **T056.3** Automate both acceptance cases for bootstrap and discovery and retain pass/fail evidence.

- **AC056.1** A trusted fresh host finds the correct cluster with multicast disabled and no IP list.
- **AC056.2** An empty registry or timeout leaves auto-join waiting without creating a second cluster.

### F057 · Trusted auto-registration · Milestone B · R04 R05 R12

**US057** As an administrator, I want to admit provisioned nodes without manual approval.

- **T057.1** Validate certificate identity, cluster scope and allowed role.
- **T057.2** Upsert one registration and record the policy verdict.
- **T057.3** Automate both acceptance cases for trusted auto-registration and retain pass/fail evidence.

- **AC057.1** An eligible node registers once across five retries and proceeds without a console click.
- **AC057.2** An unapproved identity remains pending and a revoked one receives no configuration or data.

### F058 · Duplicate identity detection · Milestone B · R04 R09 R12

**US058** As a security administrator, I want to prevent two hosts from using one identity.

- **T058.1** Lock the data directory and bind UUID, certificate and incarnation.
- **T058.2** Reject duplicate claims and fence ambiguous identity ownership.
- **T058.3** Automate both acceptance cases for duplicate identity detection and retain pass/fail evidence.

- **AC058.1** A second live claim cannot receive a second vote or disturb a verified incumbent.
- **AC058.2** Ambiguous ownership blocks service for that identity and raises a correlated incident.

### F059 · Configuration download · Milestone B · R04 R12

**US059** As an operator, I want to apply central settings automatically on join.

- **T059.1** Fetch and persist the approved configuration hash.
- **T059.2** Validate disk, protocol, placement and policy before synchronization.
- **T059.3** Automate both acceptance cases for configuration download and retain pass/fail evidence.

- **AC059.1** A new host applies the approved revision without restarting any existing process.
- **AC059.2** An incompatible revision blocks readiness and displays the rejected field.

### F060 · Automatic synchronization · Milestone B · R03 R07 R12

**US060** As an operator, I want to resume replica setup after interruption.

- **T060.1** Create one learner and record checkpoint generation and chunk progress.
- **T060.2** Verify the snapshot and apply the remaining log in index order.
- **T060.3** Automate both acceptance cases for automatic synchronization and retain pass/fail evidence.

- **AC060.1** A restart halfway through transfer resumes verified chunks of the same generation.
- **AC060.2** A changed checkpoint generation discards stale partial data and converges at the captured index.

### F061 · Replica activation · Milestone B · R03 R06 R12

**US061** As an application owner, I want to send traffic only to ready replicas.

- **T061.1** Implement barrier, digest, revision and sustained health checks.
- **T061.2** Publish readiness and enable session forwarding after all gates pass.
- **T061.3** Automate both acceptance cases for replica activation and retain pass/fail evidence.

- **AC061.1** Under the reference join workload p95 readiness is within 120 seconds with and without multicast.
- **AC061.2** A failed health sample at second 29 resets stabilization and prevents early client access.

### F062 · Managed voter limits · Milestone C · R03 R04 R12

**US062** As a cluster administrator, I want to control voting membership while scaling out.

- **T062.1** Validate voter bounds and deterministic placement rules.
- **T062.2** Serialize joint changes and recheck policy after each commit.
- **T062.3** Automate both acceptance cases for managed voter limits and retain pass/fail evidence.

- **AC062.1** With five ready nodes and target and cap of three, exactly three vote and two serve as non-voters.
- **AC062.2** Concurrent joins cannot exceed the cap in a stable configuration or bypass required zone rules.

### F063 · Automatic rejoin · Milestone B · R03 R07 R09 R12

**US063** As an operator, I want to recover a restarted node without re-enrollment.

- **T063.1** Check persisted identity and committed membership before selecting recovery mode.
- **T063.2** Resume matched history or install a new checkpoint below the retention floor.
- **T063.3** Automate both acceptance cases for automatic rejoin and retain pass/fail evidence.

- **AC063.1** A restarted voter with intact storage catches up without changing the number of votes.
- **AC063.2** A former leader beyond the retention floor resynchronizes before serving and stale writes never reappear.

### F064 · Failed-node replacement · Milestone C · R03 R04 R09 R12

**US064** As an operator, I want to restore desired capacity after permanent failure.

- **T064.1** Corroborate failure and reserve one spare or provisioning request per slot.
- **T064.2** Catch up the replacement and commit the swap before retiring the old identity.
- **T064.3** Automate both acceptance cases for failed-node replacement and retain pass/fail evidence.

- **AC064.1** With A and B healthy and C failed, eligible D replaces C once and the final voters are A, B and D.
- **AC064.2** With no spare or adapter the deficit remains visible and losing quorum blocks a swap even if D arrives.

### F065 · Automatic decommissioning · Milestone C · R03 R04 R06 R12

**US065** As an operator, I want to retire surplus capacity safely.

- **T065.1** Plan scale-in from desired state and preview quorum and placement.
- **T065.2** Transfer leadership, drain traffic, commit removal and revoke credentials.
- **T065.3** Automate both acceptance cases for automatic decommissioning and retain pass/fail evidence.

- **AC065.1** An authorized reduction from five nodes to four with three required voters retires one non-voter and preserves its disk.
- **AC065.2** A heartbeat timeout alone never removes a node and a request below the configured minimum remains blocked.

### F066 · Lifecycle recovery and fencing · Milestone C · R03 R04 R09 R12

**US066** As a reliability engineer, I want to resume interrupted operations without duplicate membership changes.

- **T066.1** Persist operation keys, stage checkpoints and committed retirement markers.
- **T066.2** Reconcile actual membership before retries and deny stale identities.
- **T066.3** Automate both acceptance cases for lifecycle recovery and fencing and retain pass/fail evidence.

- **AC066.1** A crash after removal but before the registry update resumes bookkeeping without repeating removal.
- **AC066.2** Restoring a stale registry cannot reactivate a retired node or restore its voting rights.

### F067 · Lifecycle console and audit · Milestone C · R04 R10 R11 R12

**US067** As a support engineer, I want to see why an operation is delayed or blocked.

- **T067.1** Build the Svelte lifecycle view and Rust status and action endpoints.
- **T067.2** Add role checks, metrics, structured transition history and alerts.
- **T067.3** Automate both acceptance cases for lifecycle console and audit and retain pass/fail evidence.

- **AC067.1** A stalled join displays its failed gate, next retry and alert after ten minutes.
- **AC067.2** A viewer cannot retire a node and an automated change records policy revision and both voter sets.

## E14 · Management API and health checks

R13 · Platform · See section 5.1.

### F068 · API specification · Milestone B · R10 R13

**US068** As an integration developer, I want to generate a client from the deployed API.

- **T068.1** Publish versioned OpenAPI schemas and authenticated documentation.
- **T068.2** Add contract comparison and generated-client smoke tests.
- **T068.3** Automate both acceptance cases for api specification and retain pass/fail evidence.

- **AC068.1** An authorized client reads the schema and decodes status and problem responses.
- **AC068.2** Removing a required response field fails the compatibility gate.

### F069 · Request controls · Milestone B · R10 R13

**US069** As an automation developer, I want to retry management operations safely.

- **T069.1** Implement request IDs, cursor limits and per-principal throttling.
- **T069.2** Persist idempotency fingerprints and revision preconditions.
- **T069.3** Automate both acceptance cases for request controls and retain pass/fail evidence.

- **AC069.1** Two matching submissions return the same job while changed content returns 409.
- **AC069.2** An edit without If-Match returns 428 and throttled requests receive Retry-After.

### F070 · Startup and liveness · Milestone B · R07 R12 R13

**US070** As a platform engineer, I want to distinguish recovery from a stalled process.

- **T070.1** Implement startup latch and runtime watchdog.
- **T070.2** Serve minimal private GET and HEAD probes.
- **T070.3** Automate both acceptance cases for startup and liveness and retain pass/fail evidence.

- **AC070.1** A recovering process returns startup 503 and live 200 until recovery finishes.
- **AC070.2** A simulated watchdog stall beyond ten seconds returns live 503 while a DB outage alone does not.

### F071 · Traffic readiness · Milestone B · R03 R06 R12 R13

**US071** As a load balancer operator, I want to route traffic to nodes that can serve it.

- **T071.1** Compute default, writable and readable gates.
- **T071.2** Invalidate stale route proofs and withdraw on drain.
- **T071.3** Automate both acceptance cases for traffic readiness and retain pass/fail evidence.

- **AC071.1** A healthy forwarding replica returns ready 200 and writable 503 while the active primary passes both.
- **AC071.2** A minority partition fails strict readiness within two seconds and stays live.

### F072 · Local status and components · Milestone B · R04 R10 R13

**US072** As a support engineer, I want to locate a failed dependency.

- **T072.1** Provide status snapshots and component durations.
- **T072.2** Attach stable reasons, timestamps and freshness markers.
- **T072.3** Automate both acceptance cases for local status and components and retain pass/fail evidence.

- **AC072.1** A DB outage shows a degraded report with HTTP 200 while healthy strict service remains ready.
- **AC072.2** A report older than 15 seconds is flagged stale and cannot certify health.

### F073 · Cluster and node status · Milestone B · R03 R12 R13

**US073** As an operator, I want to identify quorum and synchronization progress.

- **T073.1** Aggregate voting, role, lag and readiness observations.
- **T073.2** Enforce cluster-scoped access and stale-data precedence.
- **T073.3** Automate both acceptance cases for cluster and node status and retain pass/fail evidence.

- **AC073.1** A three-voter group with only one reachable voter reports unavailable when confirmed.
- **AC073.2** A cross-cluster node identifier returns 404 without leaking topology.

### F074 · Live event feed · Milestone C · R10 R13

**US074** As a dashboard developer, I want to resume status updates after disconnect.

- **T074.1** Publish ordered scoped server-sent events.
- **T074.2** Support Last-Event-ID and explicit snapshot recovery.
- **T074.3** Automate both acceptance cases for live event feed and retain pass/fail evidence.

- **AC074.1** Reconnect resumes after the last acknowledged sequence without a missing change.
- **AC074.2** An expired cursor requests a new snapshot and a revoked binding ends access.

### F075 · Probe isolation · Milestone C · R06 R10 R13

**US075** As a reliability engineer, I want to trust health checks during overload.

- **T075.1** Isolate cached probes from client and DB work.
- **T075.2** Benchmark probe latency and inspect unauthenticated payloads.
- **T075.3** Automate both acceptance cases for probe isolation and retain pass/fail evidence.

- **AC075.1** Local probe p99 stays within 50 ms under the defined steady load.
- **AC075.2** Probes contain no identity details and issue no writes or backend queries.

## E15 · Management users and roles

R14 · Identity · See section 5.2.

### F076 · Initial enrollment · Milestone B · R10 R14

**US076** As an installation administrator, I want to establish an accountable first administrator.

- **T076.1** Implement one-time bootstrap and MFA enrollment.
- **T076.2** Protect the last administrative recovery path transactionally.
- **T076.3** Automate both acceptance cases for initial enrollment and retain pass/fail evidence.

- **AC076.1** Only one of two concurrent bootstrap attempts creates the initial administrator.
- **AC076.2** Concurrent attempts to remove the last recovery path cannot both succeed.

### F077 · User directory · Milestone B · R04 R10 R14

**US077** As an identity administrator, I want to invite and manage users centrally.

- **T077.1** Add user records, uniqueness rules and invitation workflow.
- **T077.2** Build searchable Svelte account list and state actions.
- **T077.3** Automate both acceptance cases for user directory and retain pass/fail evidence.

- **AC077.1** An invitation activates the intended account once and a 24-hour expired invitation fails.
- **AC077.2** Archiving a user prevents login and preserves historical audit ownership.

### F078 · Federated sign-in · Milestone B · R10 R14

**US078** As an enterprise user, I want to sign in through an approved identity provider.

- **T078.1** Validate issuer, subject, audience, nonce, PKCE and MFA claims.
- **T078.2** Map approved groups to scoped bindings.
- **T078.3** Automate both acceptance cases for federated sign-in and retain pass/fail evidence.

- **AC078.1** A valid assigned user completes login and sees only authorized clusters.
- **AC078.2** An untrusted issuer using an existing email cannot take over the account.

### F079 · Local credentials and recovery · Milestone C · R10 R14

**US079** As a local administrator, I want to recover access securely.

- **T079.1** Implement password hashing, throttling and one-use reset tokens.
- **T079.2** Implement TOTP enrollment and recovery codes.
- **T079.3** Automate both acceptance cases for local credentials and recovery and retain pass/fail evidence.

- **AC079.1** Valid recovery works once and a token older than 15 minutes fails.
- **AC079.2** Unknown users receive the same recovery response and no reusable secret appears in logs.

### F080 · Scoped authorization · Milestone B · R01 R10 R14

**US080** As a security administrator, I want to separate management roles from Trove permissions.

- **T080.1** Create the permission matrix and group binding resolver.
- **T080.2** Enforce delegated scope on API, console and event actions.
- **T080.3** Automate both acceptance cases for scoped authorization and retain pass/fail evidence.

- **AC080.1** A viewer can inspect status but cannot modify users or execute Trove data commands.
- **AC080.2** A cluster admin cannot grant itself identity administration outside delegated scope.

### F081 · Session management · Milestone C · R04 R10 R14

**US081** As an account holder, I want to review and terminate signed-in devices.

- **T081.1** Implement session inventory, expiry and logout-all.
- **T081.2** Propagate access revocations and enforce freshness during outages.
- **T081.3** Automate both acceptance cases for session management and retain pass/fail evidence.

- **AC081.1** Disabling an account ends existing management access on all nodes within five seconds.
- **AC081.2** After a control DB outage ordinary stale authorization is rejected while private probes remain available.

### F082 · Service identities · Milestone C · R10 R14

**US082** As an automation owner, I want to rotate machine credentials without downtime.

- **T082.1** Issue scoped expiring tokens with a single secret display.
- **T082.2** Support overlapping rotation, owner inventory and revocation.
- **T082.3** Automate both acceptance cases for service identities and retain pass/fail evidence.

- **AC082.1** During rotation both tokens work until the old token is revoked and only the replacement remains valid.
- **AC082.2** A scraper token cannot modify rules, open a browser session or access Trove values.

### F083 · Access audit and portability · Milestone C · R04 R10 R14

**US083** As an auditor, I want to trace identity changes across supported databases.

- **T083.1** Implement transactional identity migrations and redacted events.
- **T083.2** Run audit and concurrency fixtures on all three backend adapters.
- **T083.3** Automate both acceptance cases for access audit and portability and retain pass/fail evidence.

- **AC083.1** Each role change includes actor, target, time, scope and outcome on every backend.
- **AC083.2** Seeded passwords, MFA seeds and raw access tokens never appear in audit exports.

## E16 · Monitoring, thresholds and alerts

R15 · Reliability · See section 5.3.

### F084 · Metrics and retention · Milestone B · R10 R15

**US084** As an operator, I want to review live and historical performance.

- **T084.1** Implement bounded samples, rollups and Prometheus export.
- **T084.2** Build fleet and node charts with explicit gaps.
- **T084.3** Automate both acceptance cases for metrics and retention and retain pass/fail evidence.

- **AC084.1** A known latency histogram produces the correct aggregate p99 across two nodes.
- **AC084.2** Retention pressure removes old detail within the cap without deleting journal data.

### F085 · Threshold configuration · Milestone C · R04 R10 R15

**US085** As a cluster administrator, I want to tailor alerts to each workload.

- **T085.1** Seed the threshold catalog with units and precedence.
- **T085.2** Implement validation, history preview and versioned editing.
- **T085.3** Automate both acceptance cases for threshold configuration and retain pass/fail evidence.

- **AC085.1** A node override takes precedence and removal restores the inherited threshold.
- **AC085.2** Invalid severity ordering is rejected and a preview sends no notifications.

### F086 · Incident evaluation · Milestone C · R08 R10 R15

**US086** As an on-call engineer, I want to avoid transient and duplicate alarms.

- **T086.1** Implement hold, recovery, missing-data and severity state transitions.
- **T086.2** Persist incident fingerprints and timer state.
- **T086.3** Automate both acceptance cases for incident evaluation and retain pass/fail evidence.

- **AC086.1** At 80 percent memory for five minutes one warning fires and 59 seconds below 75 percent does not resolve it.
- **AC086.2** A missing sample prevents false recovery and continuous missing data creates a telemetry incident.

### F087 · Incident workflow · Milestone C · R10 R12 R15

**US087** As an operator, I want to acknowledge alerts and schedule maintenance.

- **T087.1** Build active and historical incident views with owner and notes.
- **T087.2** Enforce time-bound scoped silences and escalation behavior.
- **T087.3** Automate both acceptance cases for incident workflow and retain pass/fail evidence.

- **AC087.1** An acknowledged warning still escalates when the critical condition becomes true.
- **AC087.2** A silence suppresses delivery only and expiry sends the still-active incident.

### F088 · Notification channels · Milestone C · R10 R15

**US088** As a cluster administrator, I want to deliver useful alerts to the right team.

- **T088.1** Implement SMTP, signed HTTPS and optional Alertmanager routing.
- **T088.2** Provide redacted channel configuration and explicit test sends.
- **T088.3** Automate both acceptance cases for notification channels and retain pass/fail evidence.

- **AC088.1** A test destination receives a labeled event with a verifiable signature for HTTPS.
- **AC088.2** An unapproved endpoint is rejected and secrets never appear in channel reads.

### F089 · Delivery reliability · Milestone C · R03 R10 R15

**US089** As an on-call engineer, I want to receive escalation and recovery despite transient failures.

- **T089.1** Build a durable outbox, retries and deduplication keys.
- **T089.2** Schedule grouping, escalation, repeat and recovery messages.
- **T089.3** Automate both acceptance cases for delivery reliability and retain pass/fail evidence.

- **AC089.1** An unacknowledged critical event reaches the secondary route after ten minutes and recovery generates one logical resolution per notified route.
- **AC089.2** A worker restart after a transient failure reuses the event ID and exhausted deliveries remain inspectable.

### F090 · Independent monitoring · Milestone C · R03 R04 R15

**US090** As a reliability engineer, I want to detect outages of the monitoring dependencies.

- **T090.1** Cache effective rules and spool critical events during DB loss.
- **T090.2** Configure independent fallback delivery and external outage checks.
- **T090.3** Automate both acceptance cases for independent monitoring and retain pass/fail evidence.

- **AC090.1** A DB outage triggers fallback delivery and queued events reconcile after reconnection.
- **AC090.2** Stopping every node results in an external outage alert without relying on the cluster.

### F091 · Operational qualification · Milestone C · R03 R07 R08 R12 R15

**US091** As a release engineer, I want to verify alert and probe behavior during real failures.

- **T091.1** Generate boundary fixtures for every alert template.
- **T091.2** Run the outage matrix on all supported control backends.
- **T091.3** Automate both acceptance cases for operational qualification and retain pass/fail evidence.

- **AC091.1** Every template passes threshold, hold and recovery fixtures including falling certificate lifetime.
- **AC091.2** Quorum loss and storage failure remain fenced even when every notification is silenced.
