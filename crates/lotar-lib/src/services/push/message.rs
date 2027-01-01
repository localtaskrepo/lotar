//! A Web Push message: encrypted to the browser's keys (RFC 8291, `aes128gcm`) and signed with the server's VAPID key
//! (RFC 8292). The `web-push` crate would do both through OpenSSL, which the lotar binary doesn't link.

use crate::api_types::PushKeys;
use crate::{LoTaRError, LoTaRResult};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hkdf::Hkdf;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::sec1::ToSec1Point;
use p256::{PublicKey, SecretKey};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

const RECORD_SIZE: u32 = 4096;
const TOKEN_VALID_SECONDS: i64 = 12 * 60 * 60;
/// Who a push service can ask about these messages. A constant: the server's own address may be private.
const CONTACT: &str = "https://github.com/localtaskrepo/lotar";

fn failed(what: &str, err: impl std::fmt::Display) -> LoTaRError {
    LoTaRError::Message(format!("{what}: {err}"))
}

fn random_bytes<const N: usize>() -> LoTaRResult<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|err| failed("The system gave no random numbers", err))?;
    Ok(bytes)
}

fn secret_key() -> LoTaRResult<SecretKey> {
    // Nearly every 32 bytes are a P-256 key; draw again for the few that aren't.
    loop {
        if let Ok(key) = SecretKey::from_slice(&random_bytes::<32>()?) {
            return Ok(key);
        }
    }
}

fn uncompressed(key: &PublicKey) -> Vec<u8> {
    key.to_sec1_point(false).as_bytes().to_vec()
}

/// The key pair that identifies this machine's lotar to the push services, base64url: the uncompressed public point
/// and the private scalar.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Vapid {
    pub(super) public_key: String,
    private_key: String,
}

impl Vapid {
    pub(super) fn generate() -> LoTaRResult<Self> {
        let key = secret_key()?;
        Ok(Self { public_key: URL_SAFE_NO_PAD.encode(uncompressed(&key.public_key())), private_key: URL_SAFE_NO_PAD.encode(key.to_bytes()) })
    }

    /// The `Authorization` header of a push to the service at `origin`.
    pub(super) fn authorization(&self, origin: &str, now_seconds: i64) -> LoTaRResult<String> {
        let private = URL_SAFE_NO_PAD.decode(&self.private_key).map_err(|err| failed("The stored push key is damaged", err))?;
        let key = SigningKey::from_slice(&private).map_err(|err| failed("The stored push key is damaged", err))?;
        let header = URL_SAFE_NO_PAD.encode(r#"{"typ":"JWT","alg":"ES256"}"#);
        let claims = serde_json::json!({ "aud": origin, "exp": now_seconds + TOKEN_VALID_SECONDS, "sub": CONTACT });
        let unsigned = format!("{header}.{}", URL_SAFE_NO_PAD.encode(claims.to_string()));
        let signature: Signature = key.sign(unsigned.as_bytes());
        Ok(format!("vapid t={unsigned}.{}, k={}", URL_SAFE_NO_PAD.encode(signature.to_bytes()), self.public_key))
    }
}

/// A browser's keys, decoded.
pub(super) struct Browser {
    key: PublicKey,
    auth: Vec<u8>,
}

impl Browser {
    pub(super) fn parse(keys: &PushKeys) -> LoTaRResult<Self> {
        let decode = |name: &str, value: &str| {
            URL_SAFE_NO_PAD.decode(value.trim_end_matches('=')).map_err(|err| LoTaRError::ValidationError(format!("Invalid keys.{name}: {err}")))
        };
        let key = PublicKey::from_sec1_bytes(&decode("p256dh", &keys.p256dh)?)
            .map_err(|_| LoTaRError::ValidationError("Invalid keys.p256dh: not a P-256 public key".into()))?;
        let auth = decode("auth", &keys.auth)?;
        if auth.len() != 16 {
            return Err(LoTaRError::ValidationError("Invalid keys.auth: it must be 16 bytes long".into()));
        }
        Ok(Self { key, auth })
    }

    /// `plaintext` as the body of a push message to this browser.
    pub(super) fn encrypt(&self, plaintext: &[u8]) -> LoTaRResult<Vec<u8>> {
        self.seal(&secret_key()?, random_bytes()?, plaintext)
    }

    fn seal(&self, sender: &SecretKey, salt: [u8; 16], plaintext: &[u8]) -> LoTaRResult<Vec<u8>> {
        let sender_public = uncompressed(&sender.public_key());
        let (key, nonce) = content_key(sender, &self.key, &self.auth, [&uncompressed(&self.key), &sender_public], &salt)?;
        // The delimiter 2 ends the last record, here the only one.
        let record = [plaintext, &[2]].concat();
        let sealed = Aes128Gcm::new_from_slice(&key)
            .map_err(|err| failed("Encrypting the push message", err))?
            .encrypt(&Nonce::from(nonce), record.as_slice())
            .map_err(|err| failed("Encrypting the push message", err))?;
        Ok([&salt[..], &RECORD_SIZE.to_be_bytes(), &[65], &sender_public, &sealed].concat())
    }
}

/// The message's key and nonce, which both sides derive from their own secret and the other's public key.
/// `public_keys` are the browser's and the sender's.
fn content_key(own: &SecretKey, other: &PublicKey, auth: &[u8], public_keys: [&[u8]; 2], salt: &[u8; 16]) -> LoTaRResult<([u8; 16], [u8; 12])> {
    let expand = |hkdf: &Hkdf<Sha256>, info: &[u8], out: &mut [u8]| hkdf.expand(info, out).map_err(|err| failed("Deriving the push message's key", err));
    let shared = p256::ecdh::diffie_hellman(own.to_nonzero_scalar(), other.as_affine());
    let mut input = [0; 32];
    expand(&Hkdf::new(Some(auth), shared.raw_secret_bytes()), &[b"WebPush: info\0", public_keys[0], public_keys[1]].concat(), &mut input)?;
    let hkdf = Hkdf::new(Some(salt), &input);
    let (mut key, mut nonce) = ([0; 16], [0; 12]);
    expand(&hkdf, b"Content-Encoding: aes128gcm\0", &mut key)?;
    expand(&hkdf, b"Content-Encoding: nonce\0", &mut nonce)?;
    Ok((key, nonce))
}

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::VerifyingKey;
    use p256::ecdsa::signature::Verifier;

    // The example of RFC 8291, section 5 and appendix A.
    const PLAINTEXT: &str = "When I grow up, I want to be a watermelon";
    const SENDER_PRIVATE: &str = "yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw";
    const BROWSER_PUBLIC: &str = "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
    const AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";
    const SALT: &str = "DGv6ra1nlYgDCS1FRnbzlw";
    const BODY: &str = concat!(
        "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27ml",
        "mlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPT",
        "pK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
    );

    fn keys(p256dh: &str, auth: &str) -> PushKeys {
        PushKeys { p256dh: p256dh.into(), auth: auth.into() }
    }

    #[test]
    fn the_rfc_example_encrypts_to_its_printed_body() {
        let sender = SecretKey::from_slice(&URL_SAFE_NO_PAD.decode(SENDER_PRIVATE).unwrap()).unwrap();
        let salt = URL_SAFE_NO_PAD.decode(SALT).unwrap().try_into().unwrap();
        let body = Browser::parse(&keys(BROWSER_PUBLIC, AUTH)).unwrap().seal(&sender, salt, PLAINTEXT.as_bytes()).unwrap();
        assert_eq!(URL_SAFE_NO_PAD.encode(body), BODY);
    }

    #[test]
    fn every_message_has_its_own_salt_and_sender_key() {
        let browser = Browser::parse(&keys(BROWSER_PUBLIC, AUTH)).unwrap();
        let (one, two) = (browser.encrypt(b"Hi").unwrap(), browser.encrypt(b"Hi").unwrap());
        assert_ne!(one[..16], two[..16]);
        assert_ne!(one[21..86], two[21..86]);
    }

    #[test]
    fn keys_are_accepted_with_padding_and_refused_when_broken() {
        assert!(Browser::parse(&keys(&format!("{BROWSER_PUBLIC}="), &format!("{AUTH}=="))).is_ok());
        for (p256dh, auth, named) in [("AAAA", AUTH, "p256dh"), (BROWSER_PUBLIC, "AAAA", "auth"), (BROWSER_PUBLIC, "?", "auth")] {
            let Err(LoTaRError::ValidationError(message)) = Browser::parse(&keys(p256dh, auth)) else {
                panic!("{p256dh} {auth} must be refused");
            };
            assert!(message.contains(named), "{message}");
        }
    }

    #[test]
    fn the_token_is_signed_for_the_push_services_origin() {
        let vapid = Vapid::generate().unwrap();
        let header = vapid.authorization("https://push.example", 1_000).unwrap();
        let (token, key) = header.strip_prefix("vapid t=").unwrap().split_once(", k=").unwrap();
        assert_eq!(key, vapid.public_key);
        let (unsigned, signature) = token.rsplit_once('.').unwrap();
        let claims: serde_json::Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(unsigned.split_once('.').unwrap().1).unwrap()).unwrap();
        assert_eq!(claims, serde_json::json!({ "aud": "https://push.example", "exp": 1_000 + 43_200, "sub": CONTACT }));
        let signature = Signature::from_slice(&URL_SAFE_NO_PAD.decode(signature).unwrap()).unwrap();
        let verifying = VerifyingKey::from_sec1_bytes(&URL_SAFE_NO_PAD.decode(key).unwrap()).unwrap();
        assert!(verifying.verify(unsigned.as_bytes(), &signature).is_ok());
    }
}
