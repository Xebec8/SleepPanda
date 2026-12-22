//! Native RandomX v2 hashing through the pinned upstream C API.
//!
//! The engine uses RandomX's light-mode VM for validation. It is a prototype
//! integration: consensus parameters and cross-platform results still require
//! independent review before any network launch.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Mutex;

use crate::pow::Hash256;
use crate::pow_engine::PowEngine;

const RANDOMX_MAX_KEY_BYTES: usize = 60;

unsafe extern "C" {
    fn sleeppanda_randomx_create(key: *const c_void, key_size: usize) -> *mut c_void;
    fn sleeppanda_randomx_create_fast(key: *const c_void, key_size: usize) -> *mut c_void;
    fn sleeppanda_randomx_rekey(context: *mut c_void, key: *const c_void, key_size: usize) -> bool;
    fn sleeppanda_randomx_hash(
        context: *mut c_void,
        input: *const c_void,
        input_size: usize,
        output: *mut c_void,
    ) -> bool;
    fn sleeppanda_randomx_destroy(context: *mut c_void);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RandomXError {
    InvalidKeyLength,
    InitializationFailed,
    RekeyFailed,
    HashFailed,
}

struct NativeContext {
    raw: NonNull<c_void>,
}

// All access to the native VM is serialized by RandomXEngine's mutex.
unsafe impl Send for NativeContext {}

impl NativeContext {
    fn new(key: &[u8]) -> Result<Self, RandomXError> {
        Self::new_with_mode(key, false)
    }

    fn new_fast(key: &[u8]) -> Result<Self, RandomXError> {
        Self::new_with_mode(key, true)
    }

    fn new_with_mode(key: &[u8], fast: bool) -> Result<Self, RandomXError> {
        if key.is_empty() || key.len() > RANDOMX_MAX_KEY_BYTES {
            return Err(RandomXError::InvalidKeyLength);
        }

        let raw = unsafe {
            if fast {
                sleeppanda_randomx_create_fast(key.as_ptr().cast(), key.len())
            } else {
                sleeppanda_randomx_create(key.as_ptr().cast(), key.len())
            }
        };
        let raw = NonNull::new(raw).ok_or(RandomXError::InitializationFailed)?;
        Ok(Self { raw })
    }

    fn rekey(&mut self, key: &[u8]) -> Result<(), RandomXError> {
        let ok =
            unsafe { sleeppanda_randomx_rekey(self.raw.as_ptr(), key.as_ptr().cast(), key.len()) };
        if ok {
            Ok(())
        } else {
            Err(RandomXError::RekeyFailed)
        }
    }

    fn hash(&mut self, input: &[u8]) -> Result<Hash256, RandomXError> {
        if input.is_empty() {
            return Err(RandomXError::HashFailed);
        }

        let mut output = [0u8; 32];
        let ok = unsafe {
            sleeppanda_randomx_hash(
                self.raw.as_ptr(),
                input.as_ptr().cast(),
                input.len(),
                output.as_mut_ptr().cast(),
            )
        };
        if ok {
            Ok(output)
        } else {
            Err(RandomXError::HashFailed)
        }
    }
}

impl Drop for NativeContext {
    fn drop(&mut self) {
        unsafe { sleeppanda_randomx_destroy(self.raw.as_ptr()) };
    }
}

/// A serialized, reusable RandomX virtual machine (light or full-memory).
pub struct RandomXEngine {
    context: Mutex<NativeContext>,
    key: Mutex<Vec<u8>>,
}

impl RandomXEngine {
    /// Initialize a light-mode VM with a 1..=60 byte RandomX key.
    pub fn new(key: &[u8]) -> Result<Self, RandomXError> {
        let context = NativeContext::new(key)?;
        Ok(Self {
            context: Mutex::new(context),
            key: Mutex::new(key.to_vec()),
        })
    }

    /// Initialize a full-memory mining VM. Requires roughly 2.1 GiB for the dataset.
    /// Dataset construction is intentionally explicit and may take several minutes.
    pub fn new_fast(key: &[u8]) -> Result<Self, RandomXError> {
        let context = NativeContext::new_fast(key)?;
        Ok(Self {
            context: Mutex::new(context),
            key: Mutex::new(key.to_vec()),
        })
    }

    /// Hash a non-empty input, updating the VM key when necessary.
    pub fn try_hash(&self, key: &[u8], input: &[u8]) -> Result<Hash256, RandomXError> {
        if key.is_empty() || key.len() > RANDOMX_MAX_KEY_BYTES {
            return Err(RandomXError::InvalidKeyLength);
        }

        let mut active_key = self.key.lock().expect("RandomX key mutex poisoned");
        let mut context = self.context.lock().expect("RandomX VM mutex poisoned");
        if active_key.as_slice() != key {
            context.rekey(key)?;
            active_key.clear();
            active_key.extend_from_slice(key);
        }
        context.hash(input)
    }
}

impl PowEngine for RandomXEngine {
    type Error = RandomXError;

    fn hash(&self, key: &[u8], input: &[u8]) -> Result<Hash256, Self::Error> {
        self.try_hash(key, input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_hex(input: &str) -> Vec<u8> {
        input
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| {
                let digit = |b: u8| match b {
                    b'0'..=b'9' => b - b'0',
                    b'a'..=b'f' => b - b'a' + 10,
                    _ => panic!("invalid hex test vector"),
                };
                digit(pair[0]) * 16 + digit(pair[1])
            })
            .collect()
    }

    #[test]
    fn matches_upstream_randomx_v2_known_answers_and_rekeys() {
        let engine = RandomXEngine::new(b"test key 000").unwrap();

        let first = engine.try_hash(b"test key 000", b"This is a test").unwrap();
        assert_eq!(
            first.as_slice(),
            decode_hex("22ec6b861b3eb23686b2efbad69513c967ecfce80983df66c9c5b4fbfb4cdb6f")
        );

        let second = engine
            .try_hash(
                b"test key 001",
                b"sed do eiusmod tempor incididunt ut labore et dolore magna aliqua",
            )
            .unwrap();
        assert_eq!(
            second.as_slice(),
            decode_hex("97024134686ce27d362ea8d86d8ef16483ac272abdabd46ef13359400777fe5e")
        );

        // Exercise the real RandomX engine through SleepPanda's canonical
        // 116-byte header serialization and proof-of-work validation path.
        let header = crate::header::BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: [2; 32],
            timestamp: 1_700_000_000,
            target: [0xff; 32],
            nonce: 42,
        };
        let check =
            crate::pow_engine::check_header_pow(&engine, b"test key 001", &header, &[0xff; 32])
                .unwrap();
        assert!(check.meets_target);
        assert_ne!(check.digest, [0; 32]);

        // Pin the approved Regtest genesis vector in the default light-mode
        // test path so CI verifies the manifest's exact header and block ID.
        use sha2::{Digest, Sha256};
        let network_id = decode_hex("c03507aefea229ae79184803d24ad8fa");
        let mut key_hasher = Sha256::new();
        key_hasher.update(b"SleepPanda/RandomX/genesis-key/v1\0");
        key_hasher.update(&network_id);
        let genesis_key = key_hasher.finalize();
        assert_eq!(
            genesis_key.as_slice(),
            decode_hex("c71f37915f501530f3b06a35052e4af75fbc51c4d7da7f8f0390f2f324bfbf29")
        );

        let genesis_header = crate::header::BlockHeader {
            version: 1,
            previous_block_hash: [0; 32],
            transaction_merkle_root: decode_hex(
                "8250667ee4386f8fdab1c4aeb2042bcae03a76834c5fc51d858b6a812a5aed3e",
            )
            .try_into()
            .unwrap(),
            timestamp: 1_798_761_602,
            target: [0xff; 32],
            nonce: 0,
        };
        let genesis_input = genesis_header.serialize();
        assert_eq!(genesis_input.len(), 116);
        assert_eq!(
            genesis_input.as_slice(),
            decode_hex("0100000000000000000000000000000000000000000000000000000000000000000000008250667ee4386f8fdab1c4aeb2042bcae03a76834c5fc51d858b6a812a5aed3e82ec366b00000000ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff0000000000000000")
                .as_slice()
        );
        let genesis_digest = engine.try_hash(&genesis_key, &genesis_input).unwrap();
        assert_eq!(
            genesis_digest.as_slice(),
            decode_hex("f84c3a44f47d14c8e159fed3d42fe486ec9ea3d9e4026e67875443bb1d67ff3b")
        );
    }

    // This allocates and initializes RandomX's ~2.1 GiB full dataset.
    // Run explicitly on a machine with sufficient RAM; keep it out of default CI.
    #[test]
    #[ignore = "requires roughly 2.1 GiB RAM and full dataset initialization"]
    fn fast_and_light_modes_match_known_answers_across_rekey() {
        let first_key = b"test key 000";
        let first_input = b"This is a test";
        let second_key = b"test key 001";
        let second_input = b"sed do eiusmod tempor incididunt ut labore et dolore magna aliqua";

        let light = RandomXEngine::new(first_key).unwrap();
        let fast = RandomXEngine::new_fast(first_key).unwrap();

        let first_light = light.try_hash(first_key, first_input).unwrap();
        let first_fast = fast.try_hash(first_key, first_input).unwrap();
        let first_expected =
            decode_hex("22ec6b861b3eb23686b2efbad69513c967ecfce80983df66c9c5b4fbfb4cdb6f");
        assert_eq!(first_light.as_slice(), first_expected.as_slice());
        assert_eq!(first_fast, first_light);

        // Rekey both VMs. The fast VM must rebuild the full dataset and still
        // match the upstream RandomX v2 known-answer vector.
        let second_light = light.try_hash(second_key, second_input).unwrap();
        let second_fast = fast.try_hash(second_key, second_input).unwrap();
        let second_expected =
            decode_hex("97024134686ce27d362ea8d86d8ef16483ac272abdabd46ef13359400777fe5e");
        assert_eq!(second_light.as_slice(), second_expected.as_slice());
        assert_eq!(second_fast, second_light);

        // Reproduce the exact regtest genesis header generated by
        // tools/genesis_miner, including a full-memory rekey to its genesis key.
        let genesis_key =
            decode_hex("c71f37915f501530f3b06a35052e4af75fbc51c4d7da7f8f0390f2f324bfbf29");
        let genesis_header = crate::header::BlockHeader {
            version: 1,
            previous_block_hash: [0; 32],
            transaction_merkle_root: decode_hex(
                "8250667ee4386f8fdab1c4aeb2042bcae03a76834c5fc51d858b6a812a5aed3e",
            )
            .try_into()
            .unwrap(),
            timestamp: 1_798_761_602,
            target: [0xff; 32],
            nonce: 0,
        };
        let genesis_input = genesis_header.serialize();
        let genesis_light = light.try_hash(&genesis_key, &genesis_input).unwrap();
        let genesis_fast = fast.try_hash(&genesis_key, &genesis_input).unwrap();
        let genesis_expected =
            decode_hex("f84c3a44f47d14c8e159fed3d42fe486ec9ea3d9e4026e67875443bb1d67ff3b");
        assert_eq!(genesis_light.as_slice(), genesis_expected.as_slice());
        assert_eq!(genesis_fast, genesis_light);
    }

    #[test]
    fn concurrent_hashes_with_key_switches_remain_correct() {
        use std::sync::Arc;
        use std::thread;

        let engine = Arc::new(RandomXEngine::new(b"test key 000").unwrap());
        let first_expected =
            decode_hex("22ec6b861b3eb23686b2efbad69513c967ecfce80983df66c9c5b4fbfb4cdb6f");
        let second_expected =
            decode_hex("97024134686ce27d362ea8d86d8ef16483ac272abdabd46ef13359400777fe5e");

        let workers: Vec<_> = (0..8)
            .map(|index| {
                let engine = Arc::clone(&engine);
                thread::spawn(move || {
                    if index % 2 == 0 {
                        engine
                            .try_hash(b"test key 000", b"This is a test")
                            .unwrap()
                    } else {
                        engine
                            .try_hash(
                                b"test key 001",
                                b"sed do eiusmod tempor incididunt ut labore et dolore magna aliqua",
                            )
                            .unwrap()
                    }
                })
            })
            .collect();

        for (index, worker) in workers.into_iter().enumerate() {
            let actual = worker.join().expect("hash worker panicked");
            let expected = if index % 2 == 0 {
                first_expected.as_slice()
            } else {
                second_expected.as_slice()
            };
            assert_eq!(actual.as_slice(), expected);
        }
    }

    #[test]
    fn invalid_rekey_does_not_change_active_key() {
        let engine = RandomXEngine::new(b"test key 000").unwrap();
        assert_eq!(
            engine.try_hash(b"", b"This is a test"),
            Err(RandomXError::InvalidKeyLength)
        );
        assert_eq!(
            engine
                .try_hash(b"test key 000", b"This is a test")
                .unwrap()
                .as_slice(),
            decode_hex("22ec6b861b3eb23686b2efbad69513c967ecfce80983df66c9c5b4fbfb4cdb6f")
                .as_slice()
        );
    }

    #[test]
    fn rejects_empty_key() {
        assert_eq!(
            RandomXEngine::new(b"").err(),
            Some(RandomXError::InvalidKeyLength)
        );
    }

    #[test]
    fn rejects_empty_input() {
        let engine = RandomXEngine::new(b"test key 000").unwrap();
        assert_eq!(
            engine.try_hash(b"test key 000", b"").err(),
            Some(RandomXError::HashFailed)
        );
    }
}
