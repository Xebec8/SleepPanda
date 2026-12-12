# Immutable block storage prototype

**Status:** implementation prototype; not yet wired into node startup or block acceptance.

The new block_store module stores serialized block payloads in a directory using a validated 32-byte block identifier as the filename. Each record contains a magic value, format version, identifier, bounded payload length, payload, and SHA-256 corruption checksum.

## Guarantees

- A completed write is synced before publication; the directory is synced on Unix after rename.
- Per-block lock files serialize concurrent writers for the same identifier.
- Re-inserting identical bytes is idempotent; different bytes under an existing identifier are rejected.
- Reads enforce the caller maximum payload size and validate framing, identifier, checksum, truncation, and trailing bytes.
- Tests cover reopening, idempotence, conflicting payloads, corruption, truncation, size bounds, and trailing bytes.

## Deliberate boundary

This module stores opaque serialized bytes. It does not decode transactions, validate proof of work, calculate block identifiers, or decide whether a block belongs to the active chain. The caller must pass an identifier derived from an independently validated block. It is not yet connected to block acceptance, the branch index, or startup recovery.

The next integration step is a canonical bounded block decoder/encoder and recovery that reconciles block bytes, chain index, and chainstate journal.
