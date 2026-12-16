# SleepPanda (SPND)

SleepPanda is an experimental, independent, CPU-minable proof-of-work cryptocurrency project.

> **Status: early development.** This repository is a project specification and development starting point. A working blockchain, consensus implementation, wallet, miner, and network have not yet been released. Do not use this project to store or send funds.

## Project goals

- Independent blockchain with a transparent UTXO transaction model.
- Fair launch: no premine, founder allocation, hidden developer wallet, or private mining period.
- CPU-accessible proof of work, with RandomX under evaluation for ASIC resistance.
- Approximately 60-second target block interval.
- Publicly verifiable issuance and transaction history.
- Beginner-friendly node, wallet, and mining software when the protocol is implemented and reviewed.

## Monetary policy

- Maximum supply: **22,000,000 SPND**.
- Initial block subsidy: **50 SPND** until 3,000,000 SPND have been issued (60,000 full-reward blocks).
- Thereafter: **1 SPND per block**, until the 22,000,000 SPND cap is reached.
- The final subsidy must be reduced to the exact remaining supply. No block subsidy may be created after the cap; transaction fees may continue.
- No premine or founder allocation.

At a 60-second target, 60,000 blocks would take about 41.7 days on average. Actual timing depends on block production and difficulty. The 1 SPND phase requires a further 19,000,000 blocks (about 36.1 years at target spacing), so total issuance takes about 36.3 years under idealized target timing. The 1 SPND phase is finite; this is a hard-cap schedule, not a perpetual tail emission.

## Development principles

1. Specify consensus rules before implementing a mainnet.
2. Build and test a deterministic genesis block and chain-validation rules.
3. Implement the specified Bitcoin-style periodic retarget: 2,016-block intervals, 60-second target spacing, and a bounded 4×/¼× adjustment. This is a proposed SleepPanda rule, not a copy of Bitcoin's SHA-256 target encoding.
4. Integrate and independently review the selected proof-of-work algorithm.
5. Build node, wallet, miner, and explorer components.
6. Run a public testnet and security review before considering a mainnet launch.

## Repository map

- `WHITEPAPER.md` — protocol and monetary-policy draft.
- `docs/` — technical design and implementation notes, including [`mempool-lifecycle.md`](docs/mempool-lifecycle.md) for transaction-pool refresh and block-acceptance integration.
- `docs/transaction-authentication-design.md` — proposed signature, spend-validation, and transaction-ID rules (not yet activated consensus).
- `src/` — future node and consensus implementation.
- `wallet/` — future wallet software.
- `miner/` — future mining software.
- `explorer/` — future block and transaction explorer.

## Safety

This project is experimental and is not production-ready. Never enter a real private key or seed phrase into experimental software. Do not assume SPND has a market value or that mining will be profitable.

## Contributing

Design discussions and careful testing are welcome. Consensus changes should be documented, reviewed, and covered by tests before use.
