//! Export/import file (.rrmg): connections + passwords, encrypted with a password the user picks.
//! Key: Argon2id (default params) over the password and a random salt. Cipher: AES-256-GCM,
//! which also detects a wrong password or a tampered file.
use aes_gcm::aead::{Aead, Generate, Key, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::Argon2;
use serde::{Deserialize, Serialize};

/// Kept from the old project name so earlier backups still import.
const FORMAT: &str = "rustremotemg-backup";
/// Names the KDF parameters, so a future version can change them and still read old files.
const KDF: &str = "argon2id-19456-2-1";

#[derive(Serialize, Deserialize)]
struct Envelope {
    format: String,
    version: u32,
    kdf: String,
    salt: Vec<u8>,
    nonce: Vec<u8>,
    data: Vec<u8>,
}

fn derive(password: &str, salt: &[u8]) -> Result<Aes256Gcm, String> {
    let mut key = [0u8; 32];
    Argon2::default()
        .hash_password_into(password.as_bytes(), salt, &mut key)
        .map_err(|e| format!("Falha ao derivar a chave: {e}"))?;
    Aes256Gcm::new_from_slice(&key).map_err(|e| e.to_string())
}

pub fn encrypt(plain: &[u8], password: &str) -> Result<Vec<u8>, String> {
    // 16 random bytes of salt, taken from the crate's OS-backed key generator.
    let salt = Key::<Aes256Gcm>::generate()[..16].to_vec();
    let nonce = Nonce::generate();
    let data = derive(password, &salt)?
        .encrypt(&nonce, plain)
        .map_err(|_| "Falha ao criptografar.".to_string())?;
    let env = Envelope {
        format: FORMAT.into(),
        version: 1,
        kdf: KDF.into(),
        salt,
        nonce: nonce.to_vec(),
        data,
    };
    serde_json::to_vec(&env).map_err(|e| e.to_string())
}

pub fn decrypt(file: &[u8], password: &str) -> Result<Vec<u8>, String> {
    let env: Envelope = serde_json::from_slice(file)
        .map_err(|_| "Arquivo inválido: não é um backup do rustyRemote.".to_string())?;
    if env.format != FORMAT || env.version != 1 || env.kdf != KDF {
        return Err("Versão de backup não suportada.".into());
    }
    let nonce = Nonce::try_from(&env.nonce[..]).map_err(|_| "Arquivo corrompido.".to_string())?;
    derive(password, &env.salt)?
        .decrypt(&nonce, env.data.as_ref())
        .map_err(|_| "Senha incorreta ou arquivo alterado.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_wrong_password_and_tamper() {
        let file = encrypt(b"segredo", "senha-forte-123").unwrap();
        assert!(!String::from_utf8_lossy(&file).contains("segredo"));
        assert_eq!(decrypt(&file, "senha-forte-123").unwrap(), b"segredo");
        assert!(decrypt(&file, "outra-senha").is_err());
        let mut env: Envelope = serde_json::from_slice(&file).unwrap();
        env.data[0] ^= 1;
        let bad = serde_json::to_vec(&env).unwrap();
        assert!(decrypt(&bad, "senha-forte-123").is_err());
        assert!(decrypt(b"not json", "x").is_err());
    }
}
