# ADR-0001: Centralized dashboard server with a local daemon per device

- Status: Accepted
- Date: 2026-12-30

## Context

MyPulse must let team members see each other's ongoing engineering activity
without changing developer workflows. Clients are on macOS (Linux and later
Windows), may be offline or behind NAT, and must not require peer-to-peer
connectivity. The lab already runs a dashboard backend (MyRuntime), but its
source lives in a separate repository that MyPulse must not modify.

## Decision

1. Each device runs a single **local daemon** (`mypulse-daemon`, started by
   `mypulse start` or a user-level launchd/systemd unit) that owns discovery,
   watching, sessions, the SQLite outbox and the only outbound HTTPS connection.
2. The **CLI** (`mypulse`) and agent hooks talk to the daemon over a per-user
   Unix socket (0700 directory, 0600 socket, peer-uid check). They never open
   remote connections themselves, so every repository, worktree and agent shares
   one queue and one sync loop.
3. Clients always connect **outbound** to a centralized dashboard server over
   HTTP(S) carrying JSON batches and SSE. No P2P, no broker, no Redis/Kafka.
4. Because the MyRuntime dashboard source is not part of this repository and
   cannot be modified, MyPulse v0.1 ships a **standalone reference server**
   (`mypulse-server`) implementing the full `/api/v1/mypulse/*` contract and an
   embedded Team Activity dashboard. The API contract is versioned so the
   reference module can later be mounted into the existing dashboard backend.

## Consequences

- One process performs all git/filesystem work per device, enabling
  single-flight refreshes and bounded git subprocess concurrency.
- Offline operation is natural: everything queues locally in SQLite.
- The reference server is an extra deployable component until integrated into
  the lab dashboard; its schema and API are deliberately small and portable.
- Native credential storage and local IPC restrict blast radius if the network
  is compromised.
