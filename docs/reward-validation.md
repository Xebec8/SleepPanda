# Fee-aware block reward validation

**Status:** The reward limit is implemented and enforced by the current block-connection path. This is a consensus prototype, not by itself a mainnet-ready network.

SleepPanda amounts use integer atomic units (100,000,000 per SPND). The subsidy schedule is implemented by `subsidy_for_next_block(issued_subsidy)` in the crate root:

- 50 SPND while cumulative subsidy issuance before the candidate block is below 3,000,000 SPND.
- 1 SPND once the initial tranche has been reached.
- The final subsidy is truncated to the exact remaining amount.
- Subsidy is zero after 22,000,000 SPND has been issued.

The block reward is a **maximum allowed claim**, not a mandatory payout. A miner may claim less than the maximum. During the initial phase, a miner who finds a valid block and claims the full permitted amount can receive 50 SPND plus valid transaction fees.

## Enforcement path

- `subsidy_for_next_block(issued_subsidy)` computes the next block's scheduled subsidy from cumulative issuance.
- `reward::maximum_block_reward(issued_subsidy, valid_fees)` adds the next subsidy and independently calculated fees with checked arithmetic.
- `reward::validate_reward_claim(...)` rejects a reward claim above that maximum.
- `UtxoSet::apply_block` sums the coinbase outputs and validates the claim against the subsidy and fees before committing the staged UTXO changes.
- `apply_validated_block_transactions_with_context` applies validated ordinary transactions, calculates their fees, and passes the validated parent-chain cumulative subsidy into the UTXO block transition.
- `validate_and_connect_block` obtains that cumulative issuance from the candidate's indexed parent. The durable block-commit path then records updated cumulative subsidy issuance.

Fees are transfers of existing coins, not newly issued subsidy. They can therefore be collected after the subsidy cap has been reached. Fee totals must come from successfully validated transactions, never from a miner-supplied claim.

## Coinbase construction

`coinbase_builder::build_coinbase_transaction` constructs a coinbase paying the maximum permitted subsidy plus validated fees. It is a helper; consensus validation still checks the actual coinbase outputs and rejects overclaims. A miner choosing not to use this builder may claim less, but cannot validly claim more.

## Tests

Unit tests cover the first subsidy phase, the 3,000,000-SPND boundary, final truncated subsidy, fee collection after the cap, exact reward limits, one-atomic-unit overclaims, zero reward, and checked-add overflow. Block/UTXO transition tests also exercise reward validation as part of block connection.

## Remaining launch requirements

This reward rule does not make the project mainnet-ready. The broader network still requires finalized and independently reviewed consensus parameters, complete node and mining operation, peer-to-peer networking, wallet/address and script behavior, operational protections, cross-platform consensus testing, and an end-to-end public test network. Do not treat this document or the reward primitive alone as a mainnet launch approval.
