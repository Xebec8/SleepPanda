# First single-key spend template proposal

**Status:** Proposed for owner review; not approved and not consensus-active.

This proposal defines the smallest spend-authorization template that connects the
existing transaction signing-preimage builder to the strict Ed25519 verifier.
It deliberately avoids choosing a public-key hash or address encoding: the
32-byte Ed25519 public key is stored directly in the locking condition.

Do not use this format for real funds or a public network until it has been
reviewed, approved, implemented, and independently tested.

## Proposed locking condition

A supported single-key output has exactly 48 bytes:

- 16-byte ASCII domain tag: `SPND/Ed25519/v1\0`;
- 32-byte Ed25519 public key.

The tag is followed immediately by the raw public key. No length prefix,
additional fields, alternate encodings, or trailing bytes are allowed.

The public key is therefore visible in the output when it is created. This
proposal makes no claim of address privacy or key-hash indirection. A future
key-hash template would require a separately specified hash algorithm and
address format.

## Proposed unlocking data

The input's unlocking data is exactly one 64-byte Ed25519 signature. The
public key is taken only from the resolved previous output's locking condition;
it is not accepted from the spending input.

Any other unlocking-data length is invalid for this template.

## Proposed validation algorithm

For each input, in transaction order:

1. Resolve the input outpoint from the active UTXO set. Reject missing or
   already-spent outputs.
2. Require the previous output's locking condition to be exactly 48 bytes and
   begin with the exact 16-byte template tag.
3. Extract the 32-byte public key from the previous output.
4. Require unlocking data to be exactly 64 bytes.
5. Construct the approved signing preimage using the complete transaction,
   this input index, the resolved previous output, and the network's assigned
   32-byte network identifier.
6. Verify the signature over those exact preimage bytes using strict Ed25519.
   Reject any verification error.
7. Only after every input has passed authorization and all transaction-level
   checks have passed may the UTXO state transition be applied.

The validator must never take the previous output value or locking condition
from untrusted transaction-supplied data. The signing preimage's network
identifier must be a fixed consensus constant for the selected network, not a
caller-controlled value supplied by a peer.

## Scope and non-goals

This template proposes only one authorization type: one Ed25519 key authorizes
one input. It does not define multisignature, timelocks, scripts, key rotation,
watch-only wallets, key derivation, or address encoding.

It also does not settle transaction-ID hashing. The UTXO lookup still depends
on a canonical transaction identifier supplied by the surrounding prototype.
A separate transaction-ID/hash-suite decision and canonical transaction
serialization rules are required before a complete transaction validator can
be consensus-safe.

## Required rejection tests

An implementation should reject:

- a wrong or truncated template tag;
- a locking condition shorter or longer than 48 bytes;
- a malformed, weak, or invalid Ed25519 public key;
- unlocking data shorter or longer than 64 bytes;
- a signature made for a different transaction, input index, previous output,
  or network identifier;
- missing UTXOs, duplicate inputs, and double spends;
- a transaction if any input authorization fails, without partially mutating
  UTXO state.

Positive tests should cover multiple inputs, each independently authorized by
its own previous-output key, and verify that failed validation leaves the
entire UTXO set unchanged.

## Owner decisions requested

Please review and explicitly approve or reject these proposed v1 choices:

1. Use the exact 16-byte tag `SPND/Ed25519/v1\0`.
2. Store the raw 32-byte Ed25519 public key in each locking condition
   (48 bytes total), rather than a public-key hash.
3. Require exactly 64 bytes of unlocking data containing only the signature.
4. Use the existing strict Ed25519 verifier over the existing approved signing
   preimage, with the network ID taken from consensus configuration.
5. Support only this single-key template in the first spend-validation version;
   reject unknown locking templates.

Approval would authorize implementation of this limited template, not
consensus activation or mainnet launch.
