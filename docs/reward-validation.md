# Fee-aware block reward validation

**Status:** Implemented as a consensus primitive; not yet connected to a transaction or block-validation pipeline.

SleepPanda amounts are integer atomic units (100,000,000 per SPND). The subsidy schedule is implemented by `subsidy_for_next_block(issued_subsidy)` in the crate root:

- 50 SPND while cumulative subsidy issuance is below 3,000,000 SPND.
- 1 SPND after the initial tranche.
- The final subsidy is truncated to the exact remaining amount.
- Subsidy is zero after 22,000,000 SPND has been issued.

The new `reward` module adds:

- `maximum_block_reward(issued_subsidy, valid_fees)`: checked addition of the next subsidy and fees.
- `validate_reward_claim(issued_subsidy, valid_fees, claimed_reward)`: rejects a claimed reward total above that maximum.
- `RewardError`: distinguishes arithmetic overflow from an excessive reward claim.

Fees are transfers of existing coins, not new issuance. They may therefore be collected after the subsidy cap has been reached. The fee amount must be computed by the future block validator from valid transactions; it must never be trusted from the miner or reward transaction.

## Tests

Unit tests cover the first subsidy phase, final truncated subsidy, fee collection after the cap, exact reward limit, one-atomic-unit overclaim, zero reward, and checked-add overflow.

## Still required

This primitive does not define or construct a coinbase/reward transaction. The chain implementation must still define transaction encoding, output scripts/addresses, UTXO accounting, fee calculation, coinbase maturity, and block validation. The block validator must call this rule using cumulative subsidy from validated parent-chain state and fees independently calculated from all valid non-coinbase transactions. No mainnet launch should rely on this primitive alone.
