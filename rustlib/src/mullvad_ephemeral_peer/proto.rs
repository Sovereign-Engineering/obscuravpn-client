pub(super) const REGISTER_PEER_V1_PATH: &str = "/ephemeralpeer.EphemeralPeer/RegisterPeerV1";

#[derive(Clone, PartialEq, Eq, prost::Message)]
pub(super) struct EphemeralPeerRequestV1 {
    #[prost(bytes = "vec", tag = "1")]
    pub(super) wg_parent_pubkey: Vec<u8>,
    #[prost(bytes = "vec", tag = "2")]
    pub(super) wg_ephemeral_peer_pubkey: Vec<u8>,
    #[prost(message, optional, tag = "3")]
    pub(super) post_quantum: Option<PostQuantumRequestV1>,
}

#[derive(Clone, PartialEq, Eq, prost::Message)]
pub(super) struct PostQuantumRequestV1 {
    #[prost(message, repeated, tag = "1")]
    pub(super) kem_pubkeys: Vec<KemPubkeyV1>,
}

#[derive(Clone, PartialEq, Eq, prost::Message)]
pub(super) struct KemPubkeyV1 {
    #[prost(string, tag = "1")]
    pub(super) algorithm_name: String,
    #[prost(bytes = "vec", tag = "2")]
    pub(super) key_data: Vec<u8>,
}

#[derive(Clone, PartialEq, Eq, prost::Message)]
pub(super) struct EphemeralPeerResponseV1 {
    #[prost(message, optional, tag = "1")]
    pub(super) post_quantum: Option<PostQuantumResponseV1>,
}

#[derive(Clone, PartialEq, Eq, prost::Message)]
pub(super) struct PostQuantumResponseV1 {
    #[prost(bytes = "vec", repeated, tag = "1")]
    pub(super) ciphertexts: Vec<Vec<u8>>,
}

#[cfg(test)]
mod test {
    use super::*;
    use prost::Message;

    fn hex(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn matches_mullvad_protoc_encoding() {
        let request = EphemeralPeerRequestV1 {
            wg_parent_pubkey: vec![1, 2, 3],
            wg_ephemeral_peer_pubkey: vec![4, 5],
            post_quantum: Some(PostQuantumRequestV1 {
                kem_pubkeys: vec![
                    KemPubkeyV1 { algorithm_name: "ML-KEM-1024".into(), key_data: vec![6, 7] },
                    KemPubkeyV1 { algorithm_name: "HQC-256".into(), key_data: vec![8] },
                ],
            }),
        };
        assert_eq!(
            request.encode_to_vec(),
            hex("0a03010203120204051a210a110a0b4d4c2d4b454d2d31303234120206070a0c0a074851432d323536120108")
        );

        // Includes DAITA field 2 from Mullvad's ephemeralpeer.proto, which must be ignored.
        let response =
            EphemeralPeerResponseV1::decode(hex("0a070a02090a0a010b121b0a076d616368696e6511000000000000e03f19000000000000d03f").as_slice()).unwrap();
        assert_eq!(
            response,
            EphemeralPeerResponseV1 { post_quantum: Some(PostQuantumResponseV1 { ciphertexts: vec![vec![9, 10], vec![11]] }) }
        );
    }
}
