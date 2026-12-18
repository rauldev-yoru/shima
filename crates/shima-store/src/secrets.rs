//! Plugin secrets: one DPAPI blob per key under `secrets\<id>\`, protected for the current user
//! (`CryptProtectData` without `CRYPTPROTECT_LOCAL_MACHINE`) with per-plugin entropy
//! (`shima:<id>:` + a random salt per plugin kept beside the blobs, new after a revoke). DPAPI binds the blobs to
//! the user, not to Shima: any process of the same user that reads the salt can decrypt them,
//! which is the same trust a native plugin already has. Decrypted values are wiped from memory
//! when dropped ([`Zeroizing`]). Off Windows the stand-in stores the bytes as they are (tests
//! only; nothing secret lives on the Linux side).

use shima_core::settings::key_ok;
use std::io;
use std::path::{Path, PathBuf};
use zeroize::{Zeroize, Zeroizing};

const SALT_FILE: &str = "salt";
const SALT_BYTES: usize = 16;

pub struct Secrets {
    id: String,
    dir: PathBuf,
}

fn bad_key(key: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, format!("invalid secret key {key:?}"))
}

fn corrupt_salt() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "corrupt secrets salt")
}

impl crate::Store {
    pub fn secrets(&self, id: &str) -> Secrets {
        Secrets { id: id.to_owned(), dir: self.local.join("secrets").join(id) }
    }
}

impl Secrets {
    /// Keys come from a validated settings schema; checking again keeps a bad one from naming a path.
    fn blob(&self, key: &str) -> io::Result<PathBuf> {
        if key_ok(key) { Ok(self.dir.join(format!("{key}.bin"))) } else { Err(bad_key(key)) }
    }

    fn has_blobs(&self) -> bool {
        std::fs::read_dir(&self.dir).is_ok_and(|rd| rd.filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().ends_with(".bin")))
    }

    /// The salt, created on the first write. A salt cut short (e.g. by a power loss) blocks every
    /// save; with no blob encrypted under it there is nothing to lose, so it is made again.
    fn entropy(&self, create: bool) -> io::Result<Vec<u8>> {
        let path = self.dir.join(SALT_FILE);
        let salt = match std::fs::read(&path) {
            Ok(s) if s.len() == SALT_BYTES => s,
            Ok(_) if create && !self.has_blobs() => {
                std::fs::remove_file(&path)?;
                new_salt(&path)?
            }
            Ok(_) => return Err(corrupt_salt()),
            Err(e) if e.kind() == io::ErrorKind::NotFound && create => new_salt(&path)?,
            Err(e) => return Err(e),
        };
        Ok([format!("shima:{}:", self.id).as_bytes(), &salt].concat())
    }

    pub fn has(&self, key: &str) -> bool {
        self.blob(key).is_ok_and(|p| p.is_file())
    }

    pub fn get(&self, key: &str) -> io::Result<Option<Zeroizing<String>>> {
        let path = self.blob(key)?;
        let blob = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut plain = unprotect(&blob, &self.entropy(false)?)?;
        match String::from_utf8(std::mem::take(&mut *plain)) {
            Ok(s) => Ok(Some(Zeroizing::new(s))),
            Err(e) => {
                e.into_bytes().zeroize();
                Err(io::Error::new(io::ErrorKind::InvalidData, "secret is not UTF-8"))
            }
        }
    }

    /// Store `value`, or delete the key with `None`.
    pub fn set(&self, key: &str, value: Option<&str>) -> io::Result<()> {
        let path = self.blob(key)?;
        match value {
            Some(v) => {
                let blob = protect(v.as_bytes(), &self.entropy(true)?)?;
                crate::write_atomic(&path, &blob)
            }
            None => match std::fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
        }
    }

    /// Values of `keys` that are set (the host redacts them from the plugin's log).
    pub fn values<'a>(&self, keys: impl IntoIterator<Item = &'a str>) -> Vec<Zeroizing<String>> {
        keys.into_iter().filter_map(|k| self.get(k).ok().flatten()).collect()
    }

    /// Every secret of the plugin (consent revoked).
    pub fn remove_all(&self) -> io::Result<()> {
        crate::remove_dir(&self.dir)
    }

    /// Where the blobs are (shown when they could not be deleted).
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

/// A new salt, written whole and synced under a unique name and then hard-linked into place,
/// which fails if a salt already exists: when the window and the plugin make their first write
/// at the same time both end up with the same salt, and no reader ever sees half of one.
fn new_salt(path: &Path) -> io::Result<Vec<u8>> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let salt = random(SALT_BYTES)?;
    let tmp = crate::temp_beside(path);
    let linked = crate::write_synced(&tmp, &salt).and_then(|()| std::fs::hard_link(&tmp, path));
    let _ = std::fs::remove_file(&tmp);
    match linked {
        Ok(()) => Ok(salt),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => match std::fs::read(path)? {
            s if s.len() == SALT_BYTES => Ok(s),
            _ => Err(corrupt_salt()),
        },
        Err(e) => Err(e),
    }
}

#[cfg(windows)]
mod dpapi {
    use std::io;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom, CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    use windows::core::PCWSTR;
    use zeroize::Zeroizing;

    fn blob(b: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: b.len() as u32, pbData: b.as_ptr() as *mut u8 }
    }

    /// Copy DPAPI's output out, wipe it and free it.
    fn take(out: CRYPT_INTEGER_BLOB) -> Zeroizing<Vec<u8>> {
        unsafe {
            let v = Zeroizing::new(std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec());
            std::ptr::write_bytes(out.pbData, 0, out.cbData as usize);
            let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
            v
        }
    }

    pub fn protect(plain: &[u8], entropy: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe { CryptProtectData(&blob(plain), PCWSTR::null(), Some(&blob(entropy)), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out) }.map_err(io::Error::other)?;
        Ok(take(out))
    }

    pub fn unprotect(sealed: &[u8], entropy: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe { CryptUnprotectData(&blob(sealed), None, Some(&blob(entropy)), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out) }.map_err(io::Error::other)?;
        Ok(take(out))
    }

    pub fn random(n: usize) -> io::Result<Vec<u8>> {
        let mut v = vec![0u8; n];
        unsafe { BCryptGenRandom(None, &mut v, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.ok().map_err(io::Error::other)?;
        Ok(v)
    }
}

#[cfg(windows)]
use dpapi::{protect, random, unprotect};

#[cfg(not(windows))]
fn protect(plain: &[u8], _entropy: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
    Ok(Zeroizing::new(plain.to_vec()))
}

#[cfg(not(windows))]
fn unprotect(sealed: &[u8], _entropy: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
    Ok(Zeroizing::new(sealed.to_vec()))
}

#[cfg(not(windows))]
fn random(n: usize) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let mut v = vec![0u8; n];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut v)?;
    Ok(v)
}

#[cfg(test)]
mod tests {
    use crate::testing::TempStore;

    #[test]
    fn set_get_delete_and_revoke() {
        let t = TempStore::new("secrets");
        let s = t.store.secrets("demo");
        assert_eq!(s.get("token").unwrap(), None);
        s.set("token", Some("s3cret")).unwrap();
        assert!(s.has("token"));
        assert_eq!(s.get("token").unwrap().as_deref().map(String::as_str), Some("s3cret"));
        assert_eq!(s.values(["token", "other"]).iter().map(|v| v.as_str()).collect::<Vec<_>>(), ["s3cret"]);
        assert!(s.set("../x", Some("v")).is_err(), "a key never names a path");
        s.set("token", None).unwrap();
        assert!(!s.has("token"));
        s.set("token", Some("again")).unwrap();
        s.remove_all().unwrap();
        assert!(!t.store.local.join("secrets").join("demo").exists());
    }

    #[test]
    fn a_cut_salt_is_made_again_only_while_no_blob_depends_on_it() {
        let t = TempStore::new("salt");
        let s = t.store.secrets("demo");
        let salt = t.store.local.join("secrets/demo/salt");
        std::fs::create_dir_all(salt.parent().unwrap()).unwrap();
        std::fs::write(&salt, b"short").unwrap();
        s.set("token", Some("v1")).unwrap();
        assert_eq!(std::fs::read(&salt).unwrap().len(), super::SALT_BYTES);
        std::fs::write(&salt, b"short").unwrap();
        assert!(s.set("other", Some("v2")).is_err(), "token.bin was sealed with the lost salt: no silent new one");
    }
}
