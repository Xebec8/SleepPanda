# SleepPanda (SPND)

SleepPanda is an experimental, independent, CPU-minable proof-of-work cryptocurrency project.

> **Status: prototype / not production-ready.** This repository now contains substantial Rust consensus and node-side prototype code, but it is not a released, operational cryptocurrency network. A complete peer-to-peer node, production wallet, public mining service, and public testnet/mainnet are not available here. Do not use this project to store or send funds.

## Project goals

- Independent blockchain with a transparent UTXO transaction model.
- Fair launch: no premine, founder allocation, hidden developer wallet, or private mining period.
- CPU-accessible proof of work, with RandomX integration under development and review.
- Approximately 60-second target block interval.
- Publicly verifiable issuance and transaction history.
- Beginner-friendly node, wallet, and mining software after the protocol is implemented, tested, and reviewed.

## Monetary policy

- Maximum supply: **22,000,000 SPND**.
- Initial block subsidy: **50 SPND** while cumulative subsidy issuance is below 3,000,000 SPND (60,000 full-subsidy blocks from zero issuance).
- Thereafter: **1 SPND per block**, until the 22,000,000 SPND cap is reached.
- The final subsidy is reduced to the exact remaining supply. No block subsidy is created after the cap; transaction fees may continue.
- No premine or founder allocation.

At a 60-second target, 60,000 blocks would take about 41.7 days on average. Actual timing depends on block production and difficulty. The 1 SPND phase requires a further 19,000,000 blocks (about 36.1 years at target spacing), so total issuance takes about 36.3 years under idealized target timing. This is a hard-cap schedule, not a perpetual tail emission.

The subsidy is a **maximum permitted coinbase claim**, not a mandatory payout: a miner may claim less, but consensus validation rejects a claim above the permitted subsidy plus valid transaction fees.

## Current implementation

The Rust crate contains prototype implementations and tests for:

- Block/header structures, proof-of-work target checks, and difficulty calculations.
- UTXO transaction application, spend validation, coinbase maturity, and reward-claim enforcement.
- Block and transaction validation, chainwork-based fork choice, block storage, and chainstate recovery.
- Branch-aware block indexing and validated chain reorganization.
- Mempool admission, dependency handling, revalidation, and ancestor-package transaction selection.
- Coinbase construction, mining templates, bounded nonce scanning, and a worker/job coordination prototype.
- Ed25519 verification primitives and RandomX-related integration modules.

These components do **not** by themselves constitute a complete, interoperable, secure network. Some protocol decisions and interfaces remain proposals or prototypes; the presence of code or unit tests is not a security audit or a claim of mainnet readiness.

## Development principles

1. Specify and freeze consensus rules before any mainnet launch.
2. Maintain deterministic genesis and chain-validation behavior.
3. Implement the specified periodic retarget: 2,016-block intervals, 60-second target spacing, and a bounded 4×/¼× adjustment. This is a proposed SleepPanda rule, not a copy of Bitcoin's SHA-256 target encoding.
4. Independently review the proof-of-work integration and its build/runtime assumptions.
5. Complete the peer-to-peer node, wallet, miner, and explorer components.
6. Run a public testnet, conduct independent security reviews, and resolve critical findings before considering a mainnet launch.

## Repository map

- `WHITEPAPER.md` — protocol and monetary-policy draft.
- `docs/` — technical designs, specifications, and implementation notes.
- `docs/node-runtime-polling.md` — bounded peer polling and event-loop integration responsibilities.
- `docs/mempool-lifecycle.md` — transaction-pool refresh and block-acceptance integration.
- `docs/reward-validation.md` — reward schedule and block reward-claim enforcement.
- `docs/transaction-authentication-design.md` — signature, spend-validation, and transaction-ID design status.
- `src/` — Rust consensus, chainstate, storage, mempool, and mining prototypes.
- `wallet/`, `miner/`, and `explorer/` — planned application components; not yet a complete released suite.

## Safety

This project is experimental and is not production-ready. Never enter a real private key or seed phrase into experimental software. Do not assume SPND has a market value or that mining will be profitable.

## Contributing

Design discussions and careful testing are welcome. Consensus changes should be documented, reviewed, and covered by tests before use.
