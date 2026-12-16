//! Safe wrapper around `pqcrypto_hqc::ffi` for PQClean HQC-256.
//!
//! We wrap the C FFI entry points directly instead of `pqcrypto_hqc::hqc256`:
//! - `pqcrypto_hqc::hqc256::Ciphertext::from_bytes` checks only the slice length, and `pqcrypto_hqc::hqc256::decapsulate` asserts `PQCLEAN_HQC256_CLEAN_crypto_kem_dec(..) == 0`. PQClean returns `-1` on any modified ciphertext, so a corrupted 14,421-byte ciphertext from the exit would panic.
//! - `pqcrypto_hqc::hqc256` stores keys and ciphertexts as `Copy` stack arrays without zeroizing secret material on drop, and requires `pqcrypto-traits` to access raw bytes.

use pqcrypto_hqc::ffi::{
    PQCLEAN_HQC256_CLEAN_CRYPTO_BYTES, PQCLEAN_HQC256_CLEAN_CRYPTO_CIPHERTEXTBYTES, PQCLEAN_HQC256_CLEAN_CRYPTO_PUBLICKEYBYTES,
    PQCLEAN_HQC256_CLEAN_CRYPTO_SECRETKEYBYTES, PQCLEAN_HQC256_CLEAN_crypto_kem_dec, PQCLEAN_HQC256_CLEAN_crypto_kem_keypair,
};
use std::array::TryFromSliceError;
use zeroize::{Zeroize, Zeroizing};

const PUBLIC_KEY_LEN: usize = PQCLEAN_HQC256_CLEAN_CRYPTO_PUBLICKEYBYTES;
const SECRET_KEY_LEN: usize = PQCLEAN_HQC256_CLEAN_CRYPTO_SECRETKEYBYTES;
const CIPHERTEXT_LEN: usize = PQCLEAN_HQC256_CLEAN_CRYPTO_CIPHERTEXTBYTES;
const SHARED_SECRET_LEN: usize = PQCLEAN_HQC256_CLEAN_CRYPTO_BYTES;

pub(super) struct Hqc256PublicKey(Box<[u8; PUBLIC_KEY_LEN]>);

impl Hqc256PublicKey {
    pub(super) fn into_vec(self) -> Vec<u8> {
        let boxed_slice: Box<[u8]> = self.0;
        boxed_slice.into_vec()
    }
}

pub(super) struct Hqc256SecretKey(Box<[u8; SECRET_KEY_LEN]>);

impl Drop for Hqc256SecretKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

pub(super) struct Hqc256Ciphertext<'a>(&'a [u8; CIPHERTEXT_LEN]);

impl<'a> TryFrom<&'a [u8]> for Hqc256Ciphertext<'a> {
    type Error = TryFromSliceError;

    fn try_from(bytes: &'a [u8]) -> Result<Self, Self::Error> {
        bytes.try_into().map(Self)
    }
}

pub(super) struct Hqc256SharedSecret(Zeroizing<[u8; SHARED_SECRET_LEN]>);

impl Hqc256SharedSecret {
    pub(super) fn as_bytes(&self) -> &[u8; SHARED_SECRET_LEN] {
        &self.0
    }
}

#[must_use]
pub(super) fn hqc256_generate_keypair() -> (Hqc256SecretKey, Hqc256PublicKey) {
    let mut public_key = Hqc256PublicKey(Box::new([0u8; PUBLIC_KEY_LEN]));
    let mut secret_key = Hqc256SecretKey(Box::new([0u8; SECRET_KEY_LEN]));
    // SAFETY: `public_key` and `secret_key` point to valid mutable buffers of `PUBLIC_KEY_LEN` and `SECRET_KEY_LEN` bytes as required by PQClean HQC-256.
    let ret = unsafe { PQCLEAN_HQC256_CLEAN_crypto_kem_keypair(public_key.0.as_mut_ptr(), secret_key.0.as_mut_ptr()) };
    assert_eq!(ret, 0);
    (secret_key, public_key)
}

impl Hqc256SecretKey {
    #[must_use]
    pub(super) fn decapsulate(&self, Hqc256Ciphertext(ciphertext): Hqc256Ciphertext<'_>) -> Option<Hqc256SharedSecret> {
        let mut shared_secret = Hqc256SharedSecret(Zeroizing::new([0u8; SHARED_SECRET_LEN]));
        // SAFETY: `shared_secret`, `ciphertext`, and `self` point to buffers of `SHARED_SECRET_LEN`, `CIPHERTEXT_LEN`, and `SECRET_KEY_LEN` bytes as required by PQClean HQC-256.
        let ret = unsafe { PQCLEAN_HQC256_CLEAN_crypto_kem_dec(shared_secret.0.as_mut_ptr(), ciphertext.as_ptr(), self.0.as_ptr()) };
        (ret == 0).then_some(shared_secret)
    }
}

#[cfg(test)]
impl TryFrom<Vec<u8>> for Hqc256PublicKey {
    type Error = Vec<u8>;

    fn try_from(bytes: Vec<u8>) -> Result<Self, Self::Error> {
        Box::<[u8; PUBLIC_KEY_LEN]>::try_from(bytes).map(Self)
    }
}

#[cfg(test)]
impl Hqc256PublicKey {
    pub(super) fn encapsulate(&self) -> (Vec<u8>, Hqc256SharedSecret) {
        let mut ciphertext = vec![0u8; CIPHERTEXT_LEN];
        let mut shared_secret = Hqc256SharedSecret(Zeroizing::new([0u8; SHARED_SECRET_LEN]));
        // SAFETY: `ciphertext`, `shared_secret`, and `self` point to buffers of `CIPHERTEXT_LEN`, `SHARED_SECRET_LEN`, and `PUBLIC_KEY_LEN` bytes as required by PQClean HQC-256.
        let ret =
            unsafe { pqcrypto_hqc::ffi::PQCLEAN_HQC256_CLEAN_crypto_kem_enc(ciphertext.as_mut_ptr(), shared_secret.0.as_mut_ptr(), self.0.as_ptr()) };
        assert_eq!(ret, 0);
        (ciphertext, shared_secret)
    }
}
