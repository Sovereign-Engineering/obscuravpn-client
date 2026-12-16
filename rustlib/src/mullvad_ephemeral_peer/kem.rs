use super::hqc256::{Hqc256Ciphertext, Hqc256SecretKey, hqc256_generate_keypair};
use super::proto::KemPubkeyV1;
use crate::quicwg::PresharedKey;
use ml_kem::kem::{Decapsulate, Kem};
use ml_kem::{DecapsulationKey1024, KeyExport, MlKem1024};
use sha2::{Digest, Sha256};
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

const ML_KEM_1024_NAME: &str = "ML-KEM-1024";
const HQC_256_NAME: &str = "HQC-256";
const KEM_COUNT: usize = 2;
const SHARED_SECRET_LEN: usize = 32;

#[derive(Debug, Error)]
pub enum KemError {
    #[error("expected {KEM_COUNT} ciphertexts, received {0}")]
    CiphertextCount(usize),
    #[error("{algorithm} ciphertext has invalid length {actual}")]
    CiphertextLength { algorithm: &'static str, actual: usize },
    #[error("{algorithm} decapsulation failed")]
    Decapsulation { algorithm: &'static str },
}

pub(super) struct HybridKem {
    ml_kem_secret_key: DecapsulationKey1024,
    hqc_secret_key: Hqc256SecretKey,
}

impl HybridKem {
    #[must_use]
    pub(super) fn generate() -> (Self, Vec<KemPubkeyV1>) {
        let (ml_kem_secret_key, ml_kem_public_key) = MlKem1024::generate_keypair();
        let (hqc_secret_key, hqc_public_key) = hqc256_generate_keypair();
        let pubkeys = vec![
            KemPubkeyV1 { algorithm_name: ML_KEM_1024_NAME.into(), key_data: ml_kem_public_key.to_bytes().to_vec() },
            KemPubkeyV1 { algorithm_name: HQC_256_NAME.into(), key_data: hqc_public_key.into_vec() },
        ];
        (Self { ml_kem_secret_key, hqc_secret_key }, pubkeys)
    }

    pub(super) fn decapsulate(&self, ciphertexts: &[Vec<u8>]) -> Result<PresharedKey, KemError> {
        let [ml_kem_ciphertext, hqc_ciphertext] = ciphertexts else {
            return Err(KemError::CiphertextCount(ciphertexts.len()));
        };
        let ml_kem_secret = self.decapsulate_ml_kem(ml_kem_ciphertext)?;
        let hqc_secret = self.decapsulate_hqc(hqc_ciphertext)?;
        let mut psk = Zeroizing::new([0u8; SHARED_SECRET_LEN]);
        for ((out, a), b) in psk.iter_mut().zip(ml_kem_secret.iter()).zip(hqc_secret.iter()) {
            *out = a ^ b;
        }
        Ok(PresharedKey(psk))
    }

    fn decapsulate_ml_kem(&self, ciphertext: &[u8]) -> Result<Zeroizing<[u8; SHARED_SECRET_LEN]>, KemError> {
        let mut shared_key = self
            .ml_kem_secret_key
            .decapsulate_slice(ciphertext)
            .map_err(|_| KemError::CiphertextLength { algorithm: ML_KEM_1024_NAME, actual: ciphertext.len() })?;
        let shared_secret = Zeroizing::new(shared_key.0);
        shared_key.0.zeroize();
        Ok(shared_secret)
    }

    fn decapsulate_hqc(&self, ciphertext: &[u8]) -> Result<Zeroizing<[u8; SHARED_SECRET_LEN]>, KemError> {
        let ciphertext =
            Hqc256Ciphertext::try_from(ciphertext).map_err(|_| KemError::CiphertextLength { algorithm: HQC_256_NAME, actual: ciphertext.len() })?;
        let shared_secret = self
            .hqc_secret_key
            .decapsulate(ciphertext)
            .ok_or(KemError::Decapsulation { algorithm: HQC_256_NAME })?;
        let mut reduced = Zeroizing::new([0u8; SHARED_SECRET_LEN]);
        Sha256::new_with_prefix(shared_secret.as_bytes()).finalize_into((&mut *reduced).into());
        Ok(reduced)
    }
}

#[cfg(test)]
mod test {
    use super::super::hqc256::Hqc256PublicKey;
    use super::*;
    use ml_kem::kem::Encapsulate;
    use ml_kem::{EncapsulationKey1024, Key};

    #[test]
    fn hybrid_kem_round_trip_and_corrupted_hqc_rejection() {
        let (kem, pubkeys) = HybridKem::generate();
        let [
            KemPubkeyV1 { algorithm_name: ml_kem_name, key_data: ml_kem_pubkey },
            KemPubkeyV1 { algorithm_name: hqc_name, key_data: hqc_pubkey },
        ]: [KemPubkeyV1; KEM_COUNT] = pubkeys.try_into().unwrap();
        assert_eq!((ml_kem_name.as_str(), ml_kem_pubkey.len()), (ML_KEM_1024_NAME, 1568));
        assert_eq!((hqc_name.as_str(), hqc_pubkey.len()), (HQC_256_NAME, 7245));

        let ml_kem_key: Key<EncapsulationKey1024> = ml_kem_pubkey.as_slice().try_into().unwrap();
        let (ml_kem_ct, ml_kem_expected) = EncapsulationKey1024::new(&ml_kem_key).unwrap().encapsulate();
        let ml_kem_ct = ml_kem_ct.to_vec();

        let hqc_pubkey = Hqc256PublicKey::try_from(hqc_pubkey).unwrap();
        let (mut hqc_ct, hqc_raw_secret) = hqc_pubkey.encapsulate();

        let mut hqc_expected = [0u8; SHARED_SECRET_LEN];
        Sha256::new_with_prefix(hqc_raw_secret.as_bytes()).finalize_into((&mut hqc_expected).into());
        let expected_psk = std::array::from_fn(|i| ml_kem_expected.0[i] ^ hqc_expected[i]);

        assert_eq!(*kem.decapsulate(&[ml_kem_ct.clone(), hqc_ct.clone()]).unwrap().0, expected_psk);

        hqc_ct[0] ^= 1;
        assert!(matches!(
            kem.decapsulate(&[ml_kem_ct.clone(), hqc_ct.clone()]),
            Err(KemError::Decapsulation { algorithm: HQC_256_NAME })
        ));

        hqc_ct.pop();
        assert!(matches!(
            kem.decapsulate(&[ml_kem_ct, hqc_ct]),
            Err(KemError::CiphertextLength { algorithm: HQC_256_NAME, actual: 14420 })
        ));
    }
}
