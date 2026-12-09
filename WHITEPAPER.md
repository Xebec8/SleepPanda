# SleepPanda (SPND) — Protocol Paper

**Version:** 0.1-draft  
**Status:** Design proposal only; not a deployed or audited protocol.

## Abstract

SleepPanda is proposed as an independent, open-source proof-of-work cryptocurrency with a capped supply and a focus on accessible CPU mining. Its intended design uses a UTXO transaction model, public peer-to-peer networking, independently validating nodes, and a transparent block reward schedule.

This document records design goals. It is not evidence that a functioning network, consensus implementation, wallet, or miner exists.

## 1. Goals and non-goals

Goals:
- Independent chain, genesis block, network parameters, and peer-to-peer protocol.
- Publicly verifiable blocks, transactions, and issuance.
- CPU-accessible proof of work; RandomX is a candidate and requires careful integration and review.
- Predictable monetary issuance with a strict 22 million SPND cap.
- No premine, founder allocation, hidden developer wallet, or private mining window.

Non-goals for the first milestone:
- Promising a market price, exchange listing, return, or mining profit.
- Launching a mainnet before consensus rules and implementations are reviewed.
- Treating a standalone miner such as XMRig as a complete blockchain. A miner must submit valid work to a compatible SleepPanda node and follow this chain's consensus rules.

## 2. Monetary policy

Maximum supply is 22,000,000 SPND.

| Phase | Subsidy | Issuance boundary |
|---|---:|---|
| Initial | 5 SPND/block | Until 3,000,000 SPND of subsidy has been issued |
| Second | 1 SPND/block | Until the 22,000,000 SPND cap |
| After cap | 0 SPND/block | Fees may still be paid to miners |

The initial phase represents 600,000 full-reward blocks. At a 60-second target, this is approximately 416.7 days in expectation, not a guaranteed calendar date. The remaining 19,000,000 SPND would require 19,000,000 one-SPND blocks, approximately 36.1 years at target spacing. Total issuance time is therefore roughly 37.2 years under idealized target timing.

Consensus must calculate the remaining unissued subsidy before creating each block reward. The final reward is the lesser of the scheduled subsidy and remaining supply. Once remaining supply is zero, subsidy is zero forever. Fees are separate from subsidy and must not be counted as newly issued coins.

The exact definition of issued supply (including treatment of burned or unspendable outputs) must be made consensus-explicit before implementation.

## 3. Fair launch

The intended launch has:
- No premine or genesis spendable allocation.
- No founder/developer reward address.
- No private mining period or privileged early access.
- Publicly available source code and launch instructions before mining begins.
- Reproducible release artifacts and published checksums.

The genesis block may contain only the non-spendable data required to identify and initialize the chain. This needs an explicit, testable rule.

## 4. Blocks and transactions

The intended transaction model is UTXO-based. A transaction consumes previously created unspent outputs and creates new outputs. Nodes independently validate signatures, input availability, amounts, fees, and consensus limits.

A block is expected to contain a header, transactions, and a coinbase/reward transaction. The header must commit to the transaction set and include sufficient data for proof-of-work verification and chain selection. Exact encodings, hash functions, signature scheme, serialization, and limits remain to be specified.

## 5. Proof of work and difficulty

RandomX is a candidate proof-of-work algorithm because it is designed to make general-purpose CPUs competitive. Its use is not yet implemented or finalized. Integration must define:
- Exact RandomX version, parameters, seed derivation, and consensus activation.
- Canonical block-header hashing and nonce representation.
- Verification rules shared by every node.
- Reproducible test vectors and cross-platform tests.
- Safe memory and CPU resource handling.

A 60-second target requires responsive difficulty adjustment. LWMA is a candidate; its exact variant, window, bounds, timestamp rules, and test vectors must be fixed in the consensus specification. Nodes must reject invalid timestamps and must calculate difficulty deterministically from the same chain history.

## 6. Networking and node validation

A future node implementation must validate blocks and transactions locally rather than trusting peers. The P2P protocol must define message framing, peer discovery, synchronization, duplicate handling, resource limits, and network identifiers. Mainnet and testnet must use distinct network identifiers and genesis hashes.

## 7. Wallet and user safety

A wallet must generate keys securely, display and verify addresses, construct and sign transactions locally, and protect recovery phrases. Private keys and recovery phrases must never be sent to a server or included in logs. Wallet software requires independent security review before handling real value.

## 8. Roadmap

1. Freeze a detailed protocol specification and threat model.
2. Implement deterministic consensus primitives and unit tests.
3. Build a local multi-node development chain.
4. Implement testnet node, wallet, and miner.
5. Conduct adversarial testing, external review, and reproducible builds.
6. Only then consider a public mainnet launch.

## 9. Disclaimer

SPND is a proposed software project, not a promise of value or profit. Mining rewards, network security, and usability depend on software that has not yet been completed. Do not use experimental builds with funds or reuse important passwords or wallet seeds.
