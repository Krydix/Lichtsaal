//! Protect local files for the current Windows user, without UI prompts.
use std::{io, ptr};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};

pub fn protect(bytes: &[u8]) -> io::Result<Vec<u8>> {
    transform(bytes, true)
}

pub fn unprotect(bytes: &[u8]) -> io::Result<Vec<u8>> {
    transform(bytes, false)
}

fn transform(bytes: &[u8], encrypt: bool) -> io::Result<Vec<u8>> {
    let source = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into().map_err(|_| io::ErrorKind::InvalidInput)?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut result = CRYPT_INTEGER_BLOB::default();
    let flags = CRYPTPROTECT_UI_FORBIDDEN;
    // SAFETY: DPAPI borrows the input only during the call. Optional input
    // arguments are null. On success DPAPI owns the allocated output until
    // we copy it and release it with LocalFree.
    unsafe {
        let ok = if encrypt {
            CryptProtectData(
                &source,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                flags,
                &mut result,
            )
        } else {
            CryptUnprotectData(
                &source,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                flags,
                &mut result,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if result.pbData.is_null() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let blob = std::slice::from_raw_parts_mut(result.pbData, result.cbData as usize);
        let output = blob.to_vec();
        for byte in blob {
            ptr::write_volatile(byte, 0);
        }
        LocalFree(result.pbData.cast());
        Ok(output)
    }
}

#[test]
fn round_trip_and_reject_corruption() {
    let secret = b"example private profile";
    let mut protected = protect(secret).unwrap();
    assert!(!protected.windows(secret.len()).any(|part| part == secret));
    assert_eq!(unprotect(&protected).unwrap(), secret);
    protected.truncate(protected.len() / 2);
    assert!(unprotect(&protected).is_err());
}
