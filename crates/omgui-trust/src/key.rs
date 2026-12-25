use std::{collections::HashMap, fmt, io, path::{Path, PathBuf}, sync::{LazyLock, Mutex}};
use crate::{Challenge, KeySource, Proof, PublicKey};

use biscuit_auth::{Algorithm, PrivateKey};
use ed25519_dalek::{Signer, SigningKey};
use omgui_util_api::{LockExt, error::{Context, Errc, Error, OrCode, Result, err, fail}};
use zeroize::Zeroizing;

const SEED_LEN: usize = 32;

#[derive(Clone)]
pub struct NodeIdentity(SigningKey);

impl NodeIdentity {
    pub fn generate() -> Result<Self> {
        let mut seed = Zeroizing::new([0u8; SEED_LEN]);
        getrandom::fill(seed.as_mut_slice()).or_code(Errc::Io)?;
        Ok(Self::from_secret_bytes(&seed))
    }

    pub fn from_secret_bytes(seed: &[u8; SEED_LEN]) -> Self { Self(SigningKey::from_bytes(seed)) }
    pub(crate) fn secret_bytes(&self) -> &[u8; SEED_LEN] { self.0.as_bytes() }
    pub fn public_key(&self) -> PublicKey { PublicKey(self.0.verifying_key().to_bytes()) }
    pub fn sign(&self, message: &[u8]) -> [u8; 64] { self.0.sign(message).to_bytes() }
    pub(crate) fn biscuit(&self) -> Result<PrivateKey> {
        PrivateKey::from_bytes(self.secret_bytes(), Algorithm::Ed25519).or_code(Errc::InvalidArgument)
    }
    pub fn sign_tls13_verify(&self, transcript: &[u8]) -> Result<[u8; 64]> {
        const SPACES: [u8; 64] = [0x20; 64];
        const SERVER: &[u8] = b"TLS 1.3, server CertificateVerify\0";
        const CLIENT: &[u8] = b"TLS 1.3, client CertificateVerify\0";
        let tls13 = matches!(transcript.len(), 130 | 146)
            && transcript[..64] == SPACES
            && (transcript[64..98] == *SERVER || transcript[64..98] == *CLIENT);
        if tls13 { Ok(self.sign(transcript)) } else { Err(err(Errc::PermissionDenied, "not a TLS 1.3 CertificateVerify transcript")) }
    }

    pub fn self_signed_tls_cert_der(&self) -> Vec<u8> {
        let tbs = tbs_certificate(&self.public_key().0);
        let signature = der_bits(&self.sign(&tbs));
        der_sequence(&[tbs, der_algorithm_ed25519(), signature])
    }
}

impl fmt::Debug for NodeIdentity { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "NodeIdentity({})", self.public_key()) } }

const NODE_KEY_STORE_ENV: &str = "OMGUI_NODE_KEY_STORE";

type Loaded = Mutex<HashMap<PathBuf, (NodeIdentity, KeySource)>>;

static LOADED: LazyLock<Loaded> = LazyLock::new(Loaded::default);

pub fn load_app_identity(data_dir: &Path) -> Result<(NodeIdentity, KeySource)> {
    remembered(&LOADED, data_dir, || {
        let file = data_dir.join("node.key");
        match std::env::var_os(NODE_KEY_STORE_ENV) {
            None => load_identity(&Slot::Keychain, &file),
            Some(store) if store == "file" => load_file_identity(&file, format!("turned off by {NODE_KEY_STORE_ENV}=file")),
            Some(store) => fail(Errc::InvalidArgument, format!("{NODE_KEY_STORE_ENV} must be \"file\", not {store:?}")),
        }
    })
}

pub(crate) fn remembered(loaded: &Loaded, data_dir: &Path, load: impl FnOnce() -> Result<(NodeIdentity, KeySource)>) -> Result<(NodeIdentity, KeySource)> {
    let mut loaded = loaded.locked();
    if let Some(pair) = loaded.get(data_dir) {
        return Ok(pair.clone());
    }
    let pair = load()?;
    loaded.insert(data_dir.to_owned(), pair.clone());
    Ok(pair)
}

pub(crate) fn load_identity(primary: &Slot, file: &Path) -> Result<(NodeIdentity, KeySource)> {
    match primary.load() {
        Ok(Some(identity)) => return Ok((identity, KeySource::Keychain)),
        Ok(None) => {}
        Err(e) if e.code == Errc::Unsupported => return load_file_identity(file, e.message),
        Err(e) => return Err(e),
    }
    let identity = Slot::File(file.to_owned()).load()?.map_or_else(NodeIdentity::generate, Ok)?;
    primary.store(identity.secret_bytes())?;
    if let Err(e) = std::fs::remove_file(file) && e.kind() != io::ErrorKind::NotFound {
        return fail(Errc::Io, format!("{}: {e}", file.display()));
    }
    Ok((identity, KeySource::Keychain))
}

pub(crate) fn load_file_identity(file: &Path, keychain_error: String) -> Result<(NodeIdentity, KeySource)> {
    let slot = Slot::File(file.to_owned());
    let source = KeySource::File { path: file.to_owned(), keychain_error };
    if let Some(identity) = slot.load()? {
        return Ok((identity, source));
    }
    let identity = NodeIdentity::generate()?;
    slot.store(identity.secret_bytes())?;
    Ok((identity, source))
}

pub(crate) enum Slot {
    Keychain,
    File(PathBuf),
}

impl Slot {
    fn load(&self) -> Result<Option<NodeIdentity>> {
        let secret = match self {
            Slot::Keychain => load_keychain()?,
            Slot::File(path) => omgui_fs::read_optional(path).with_context(|| path.display())?.map(Zeroizing::new),
        };
        let Some(bytes) = secret else { return Ok(None) };
        let seed = bytes.as_slice().try_into().map_err(|_| err(Errc::Corrupt, format!("stored node key has {} bytes, expected {SEED_LEN}", bytes.len())))?;
        Ok(Some(NodeIdentity::from_secret_bytes(seed)))
    }

    pub(crate) fn store(&self, secret: &[u8]) -> Result<()> {
        match self {
            Slot::Keychain => keychain("omgui")?.set_secret(secret).map_err(keychain_error),
            Slot::File(path) => store_private(path, secret).with_context(|| path.display()),
        }
    }
}

fn keychain(service: &str) -> Result<keyring::Entry> { keyring::Entry::new(service, "node-key").map_err(keychain_error) }

fn load_keychain() -> Result<Option<Zeroizing<Vec<u8>>>> {
    let read = |entry: &keyring::Entry| match entry.get_secret() {
        Ok(secret) => Ok(Some(Zeroizing::new(secret))),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(keychain_error(e)),
    };
    let primary = keychain("omgui")?;
    if let Some(secret) = read(&primary)? {
        return Ok(Some(secret));
    }
    let legacy = keychain("loa")?;
    let Some(secret) = read(&legacy)? else { return Ok(None) };
    primary.set_secret(&secret).map_err(keychain_error)?;
    match legacy.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(Some(secret)),
        Err(e) => Err(keychain_error(e)),
    }
}

pub(crate) fn keychain_error(e: keyring::Error) -> Error {
    match &e {
        keyring::Error::NoDefaultStore => err(UNRECOGNISED_KEYCHAIN_FAILURE, "no platform credential store"),
        keyring::Error::NoStorageAccess(inner) | keyring::Error::PlatformFailure(inner) => match crate::platform::os_status(inner.as_ref()) {
            Some(status) => keychain_status(status, &e),
            None => err(UNRECOGNISED_KEYCHAIN_FAILURE, e.to_string()),
        },
        _ => err(Errc::Io, format!("os keychain: {e}")),
    }
}

pub(crate) fn keychain_status(status: i32, detail: &dyn fmt::Display) -> Error {
    let (code, message) = match status {
        -25307 | -25294 => (Errc::Unsupported, detail.to_string()),
        -128 => (Errc::Auth, "Keychain access to Oh My GUI's identity key was denied or cancelled. Choose Always Allow when macOS asks, then try again".to_owned()),
        -25293 | -25308 => (Errc::Auth, "macOS could not ask for access to Oh My GUI's identity key; the login keychain may be locked. Unlock it, then try again".to_owned()),
        _ => (Errc::Io, format!("os keychain: {detail}")),
    };
    err(code, format!("{message} (OSStatus {status})"))
}

use crate::platform::{UNRECOGNISED_KEYCHAIN_FAILURE, store_private};

pub(crate) fn biscuit_key(key: PublicKey) -> Result<biscuit_auth::PublicKey> {
    biscuit_auth::PublicKey::from_bytes(&key.0, Algorithm::Ed25519).or_code(Errc::InvalidArgument)
}

pub(crate) fn public_key(key: &biscuit_auth::PublicKey) -> Result<PublicKey> {
    key.to_bytes().try_into().map(PublicKey).or_else(|_| fail(Errc::InvalidArgument, "not an ed25519 key"))
}

fn proof_message(challenge: &Challenge, token: &[u8]) -> Vec<u8> { [b"omgui-grant-proof/1\0".as_slice(), &challenge.0, token].concat() }

pub fn prove(holder: &NodeIdentity, challenge: &Challenge, token: &[u8]) -> Proof { Proof(holder.sign(&proof_message(challenge, token))) }

pub(crate) fn proof_valid(holder: &PublicKey, challenge: &Challenge, token: &[u8], proof: &Proof) -> bool {
    holder.verify(&proof_message(challenge, token), &proof.0)
}

fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let len = content.len();
    if len < 0x80 {
        return [[tag, len as u8].as_slice(), content].concat();
    }
    let bytes = len.to_be_bytes();
    let encoded = &bytes[(len.leading_zeros() / 8) as usize..];
    [[tag, 0x80 | encoded.len() as u8].as_slice(), encoded, content].concat()
}

fn der_sequence(items: &[Vec<u8>]) -> Vec<u8> { der_tlv(0x30, &items.concat()) }

fn der_bits(bytes: &[u8]) -> Vec<u8> { der_tlv(0x03, &[[0].as_slice(), bytes].concat()) }

fn der_algorithm_ed25519() -> Vec<u8> {
    der_sequence(&[der_tlv(0x06, &[0x2b, 0x65, 0x70])])
}

fn der_name_cn_localhost() -> Vec<u8> {
    let attribute = der_sequence(&[der_tlv(0x06, &[0x55, 0x04, 0x03]), der_tlv(0x0c, b"localhost")]);
    der_sequence(&[der_tlv(0x31, &attribute)])
}

fn tbs_certificate(public: &[u8; 32]) -> Vec<u8> {
    let algorithm = der_algorithm_ed25519();
    let spki = der_sequence(&[algorithm.clone(), der_bits(public)]);
    let validity = der_sequence(&[der_tlv(0x17, b"200101000000Z"), der_tlv(0x18, b"20991231235959Z")]);
    let extensions = der_tlv(0xa3, &der_sequence(&[
        der_sequence(&[der_tlv(0x06, &[0x55, 0x1d, 0x13]), der_tlv(0x01, &[0xff]), der_tlv(0x04, &der_sequence(&[]))]),
        der_sequence(&[der_tlv(0x06, &[0x55, 0x1d, 0x11]), der_tlv(0x04, &der_sequence(&[der_tlv(0x82, b"localhost")]))]),
    ]));
    der_sequence(&[
        der_tlv(0xa0, &der_tlv(0x02, &[0x02])),
        der_tlv(0x02, &[0x01]),
        algorithm,
        der_name_cn_localhost(),
        validity,
        der_name_cn_localhost(),
        spki,
        extensions,
    ])
}
