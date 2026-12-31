//! Whose signature a Windows program has. This only asks this computer: Windows is told not to look
//! anything up on the internet.
use super::Signature;
use std::ffi::OsStr;
use std::fs::File;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    TRUST_E_NOSIGNATURE, TRUST_E_PROVIDER_UNKNOWN, TRUST_E_SUBJECT_FORM_UNKNOWN,
};
use windows_sys::Win32::Security::Cryptography::Catalog::{
    CATALOG_INFO, CryptCATAdminAcquireContext2, CryptCATAdminCalcHashFromFileHandle2,
    CryptCATAdminEnumCatalogFromHash, CryptCATAdminReleaseCatalogContext,
    CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext,
};
use windows_sys::Win32::Security::Cryptography::{
    CERT_CONTEXT, CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW,
};
use windows_sys::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_CATALOG_INFO, WINTRUST_DATA, WINTRUST_DATA_0,
    WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_CATALOG, WTD_CHOICE_FILE,
    WTD_REVOCATION_CHECK_NONE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY,
    WTD_UI_NONE, WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
};
use windows_sys::core::{PCWSTR, w};

pub fn of(path: &Path) -> Signature {
    // It stays open, so it is the same file from here to the end.
    let Ok(file) = File::open(path) else {
        return Signature::Unknown;
    };
    // Hardly any program is longer than this, and reading it would take too long.
    if !file.metadata().is_ok_and(|data| data.len() <= 1 << 30) {
        return Signature::Unknown;
    }
    let name = wide(path.as_os_str());
    let mut whole = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: name.as_ptr(),
        hFile: file.as_raw_handle(),
        pgKnownSubject: null_mut(),
    };
    // SAFETY: `whole`, `name` and `file` outlive the call.
    let own = unsafe { verify(WTD_CHOICE_FILE, WINTRUST_DATA_0 { pFile: &mut whole }) };
    if let Signature::By(_) = own {
        return own;
    }
    // Most files of Windows itself have no signature in them. A signed list has their hashes.
    in_a_catalog(&file, &name, w!("SHA256"))
        .or_else(|| in_a_catalog(&file, &name, null()))
        .map_or(own, Signature::By)
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

/// Whose signature this is.
///
/// # Safety
/// What `what` points to has to be of the kind that `choice` says, and valid.
unsafe fn verify(choice: u32, what: WINTRUST_DATA_0) -> Signature {
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: choice,
        Anonymous: what,
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE,
        ..WINTRUST_DATA::default()
    };
    // SAFETY: `data` is whole, and the second call frees what the first one has made. The name is
    // copied before that.
    unsafe {
        let result = WinVerifyTrust(null_mut(), &mut action, (&raw mut data).cast());
        let signer = match result {
            0 => Signature::By(signer_in(&data)),
            TRUST_E_NOSIGNATURE | TRUST_E_SUBJECT_FORM_UNKNOWN | TRUST_E_PROVIDER_UNKNOWN => {
                Signature::Nobody
            }
            _ => Signature::Doubtful,
        };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(null_mut(), &mut action, (&raw mut data).cast());
        signer
    }
}

/// # Safety
/// `data` has to come from a check that went well and isn't closed yet.
unsafe fn signer_in(data: &WINTRUST_DATA) -> String {
    // SAFETY: Windows gives us these pointers, and each is only used if it is there.
    unsafe {
        let checked = WTHelperProvDataFromStateData(data.hWVTStateData);
        if checked.is_null() {
            return String::new();
        }
        let signer = WTHelperGetProvSignerFromChain(checked, 0, 0, 0);
        if signer.is_null() || (*signer).csCertChain == 0 || (*signer).pasCertChain.is_null() {
            return String::new();
        }
        name_of((*(*signer).pasCertChain).pCert)
    }
}

/// # Safety
/// `certificate` has to be valid or null.
unsafe fn name_of(certificate: *const CERT_CONTEXT) -> String {
    if certificate.is_null() {
        return String::new();
    }
    let mut name = [0; 256];
    let kind = CERT_NAME_SIMPLE_DISPLAY_TYPE;
    // SAFETY: `name` is a valid place to write, and its real length goes along. The zero at the end
    // counts too.
    let length = unsafe {
        let space = name.len() as u32;
        CertGetNameStringW(certificate, kind, 0, null(), name.as_mut_ptr(), space)
    };
    String::from_utf16_lossy(&name[..(length as usize).saturating_sub(1)])
}

fn in_a_catalog(file: &File, name: &[u16], algorithm: PCWSTR) -> Option<String> {
    let (mut admin, mut hash, mut length) = (0, [0u8; 64], 64);
    let size = size_of::<CATALOG_INFO>() as u32;
    // SAFETY: all places to write are ours, their real lengths go along, and what Windows opens here
    // is closed at the end.
    unsafe {
        if CryptCATAdminAcquireContext2(&mut admin, null(), algorithm, null(), 0) == 0 {
            return None;
        }
        let handle = file.as_raw_handle();
        let bytes = hash.as_mut_ptr();
        let done = CryptCATAdminCalcHashFromFileHandle2(admin, handle, &mut length, bytes, 0);
        let mut signer = None;
        if done != 0 {
            let hash = &mut hash[..length as usize];
            let tag: String = hash.iter().map(|byte| format!("{byte:02X}")).collect();
            let tag = wide(tag.as_ref());
            let mut list =
                CryptCATAdminEnumCatalogFromHash(admin, hash.as_ptr(), length, 0, null_mut());
            while list != 0 {
                let mut about = CATALOG_INFO {
                    cbStruct: size,
                    ..CATALOG_INFO::default()
                };
                if CryptCATCatalogInfoFromContext(list, &mut about, 0) != 0 {
                    let mut entry = WINTRUST_CATALOG_INFO {
                        cbStruct: size_of::<WINTRUST_CATALOG_INFO>() as u32,
                        pcwszCatalogFilePath: about.wszCatalogFile.as_ptr(),
                        pcwszMemberTag: tag.as_ptr(),
                        pcwszMemberFilePath: name.as_ptr(),
                        hMemberFile: handle,
                        pbCalculatedFileHash: hash.as_mut_ptr(),
                        cbCalculatedFileHash: length,
                        hCatAdmin: admin,
                        ..WINTRUST_CATALOG_INFO::default()
                    };
                    let what = WINTRUST_DATA_0 {
                        pCatalog: &mut entry,
                    };
                    if let Signature::By(name) = verify(WTD_CHOICE_CATALOG, what) {
                        signer = Some(name);
                    }
                }
                if signer.is_some() {
                    CryptCATAdminReleaseCatalogContext(admin, list, 0);
                    break;
                }
                // This also closes the one before.
                let hash = hash.as_ptr();
                list = CryptCATAdminEnumCatalogFromHash(admin, hash, length, 0, &mut list);
            }
        }
        CryptCATAdminReleaseContext(admin, 0);
        signer
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::windows::system_folder;
    use std::fs;

    #[test]
    fn knows_who_signed_a_program() {
        let is_from_microsoft = |path: &Path| match of(path) {
            Signature::By(name) => name.starts_with("Microsoft"),
            _ => false,
        };
        // One with the signature in it, and one that is only in a list.
        let shell = system_folder().join(r"WindowsPowerShell\v1.0\powershell.exe");
        for file in [system_folder().join("kernel32.dll"), shell.clone()] {
            assert!(is_from_microsoft(&file), "{file:?}: {:?}", of(&file));
        }
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("copy.exe");
        fs::copy(&shell, &copy).unwrap();
        assert!(is_from_microsoft(&copy), "{:?}", of(&copy));

        let mut bytes = fs::read(&copy).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 1;
        let changed = dir.path().join("changed.exe");
        fs::write(&changed, bytes).unwrap();
        assert_eq!(of(&changed), Signature::Nobody);
        // This test, which nobody signs, and a file that isn't a program at all.
        assert_eq!(of(&std::env::current_exe().unwrap()), Signature::Nobody);
        let text = dir.path().join("a script.js");
        fs::write(&text, "x()").unwrap();
        assert_eq!(of(&text), Signature::Nobody);
        assert_eq!(of(&dir.path().join("missing.exe")), Signature::Unknown);
    }
}
