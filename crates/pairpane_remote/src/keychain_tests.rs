//! The keychain's mapping of errors, the in-memory store the tests use, and the one real round trip (not run by default:
//! it needs a keychain that is unlocked).

use pairpane_core::archive::Password;
use pairpane_core::model::{RemoteProtocol, SavedSite, server_binding};
use pretty_assertions::assert_eq;

use crate::keychain::{account, keychain_error};
use crate::{
    KEYCHAIN_SERVICE, KeychainError, KeychainPasswords, MemoryMode, MemoryPasswords, PasswordStore, new_site_id,
};

const ID: &str = "0123456789abcdef0123456789abcdef";

/// The connection `id` to `files.example`, as the user `me`.
fn site(id: &str) -> SavedSite {
    SavedSite {
        id: id.to_owned(),
        name: "Work".to_owned(),
        host: "files.example".to_owned(),
        port: Some(2222),
        user: Some("me".to_owned()),
        key_file: None,
        path: None,
        has_password: true,
        protocol: RemoteProtocol::Sftp,
        certificate: None,
        plain_accepted: false,
    }
}

fn password(text: &str) -> Password {
    Password::new(text.to_owned())
}

#[test]
fn a_missing_keychain_is_told_apart_and_nothing_else_is() {
    let platform = || Box::<dyn std::error::Error + Send + Sync>::from("the secret service said: correct horse");

    assert_eq!(
        keychain_error(keyring::Error::NoDefaultStore),
        KeychainError::Unavailable
    );

    for error in [
        keyring::Error::PlatformFailure(platform()),
        keyring::Error::NoStorageAccess(platform()),
        keyring::Error::NoEntry,
        keyring::Error::BadEncoding(b"correct horse".to_vec()),
        keyring::Error::BadDataFormat(b"correct horse".to_vec(), platform()),
        keyring::Error::TooLong("password".to_owned(), 10),
        keyring::Error::Invalid("password".to_owned(), "correct horse".to_owned()),
        keyring::Error::NotSupportedByStore("correct horse".to_owned()),
    ] {
        assert_eq!(keychain_error(error), KeychainError::Failed);
    }
}

#[test]
fn a_keychain_error_shows_and_debugs_without_a_secret() {
    for error in [KeychainError::Unavailable, KeychainError::Failed] {
        for text in [error.to_string(), format!("{error:?}")] {
            assert!(!text.contains("correct horse"), "{text}");
        }
    }

    assert_eq!(KeychainError::Unavailable.to_string(), "There is no system keychain.");
    assert_eq!(
        KeychainError::Failed.to_string(),
        "The system keychain could not be used."
    );
}

#[test]
fn the_account_of_a_connection_is_its_id_and_the_binding_of_its_server_after_a_fixed_prefix() {
    let work = site(ID);

    assert_eq!(KEYCHAIN_SERVICE, "com.mspiechowicz.pairpane");
    assert_eq!(
        account(&work),
        Some(format!("sftp-password-{ID}-{}", server_binding(&work)))
    );
    assert_eq!(
        account(&work).as_deref(),
        Some("sftp-password-0123456789abcdef0123456789abcdef-c1910b4ed034a65ca71cc476da288c74")
    );
}

/// The connection `id` to the same server as [`site`], over `protocol`.
fn over(protocol: RemoteProtocol) -> SavedSite {
    SavedSite { protocol, ..site(ID) }
}

#[test]
fn an_ftps_connection_has_an_account_of_its_own_and_plain_ftp_has_none() {
    assert_eq!(
        account(&over(RemoteProtocol::Ftps)).as_deref(),
        Some("ftps-password-0123456789abcdef0123456789abcdef-7664d36a13793bea3b6ff62684a30bcb")
    );
    assert_eq!(
        server_binding(&over(RemoteProtocol::Ftp)),
        "d8ed08c9859ce77bae66d37badc393be"
    );
    assert_eq!(account(&over(RemoteProtocol::Ftp)), None);
}

#[test]
fn a_password_kept_for_a_protocol_is_not_found_for_another() {
    let store = MemoryPasswords::new();

    store
        .set(&over(RemoteProtocol::Sftp), &password("sftp one"))
        .expect("kept");
    store
        .set(&over(RemoteProtocol::Ftps), &password("ftps one"))
        .expect("kept");

    assert_eq!(store.stored(&over(RemoteProtocol::Sftp)).as_deref(), Some("sftp one"));
    assert_eq!(store.stored(&over(RemoteProtocol::Ftps)).as_deref(), Some("ftps one"));

    store.delete(&over(RemoteProtocol::Ftps)).expect("removed");

    assert_eq!(store.stored(&over(RemoteProtocol::Ftps)), None);
    assert_eq!(store.stored(&over(RemoteProtocol::Sftp)).as_deref(), Some("sftp one"));
}

#[test]
fn a_plain_ftp_connection_never_has_a_password_kept() {
    let memory = MemoryPasswords::new();
    let ftp = over(RemoteProtocol::Ftp);

    memory.seed(&ftp, "seeded");

    assert_eq!(memory.stored(&ftp), None);
    assert!(memory.get(&ftp).expect("answered").is_none());
    assert_eq!(memory.set(&ftp, &password("correct horse")), Err(KeychainError::Failed));
    assert_eq!(memory.delete(&ftp), Ok(()));
    assert_eq!(memory.stored(&ftp), None);

    // Whatever the keychain is like, plain FTP gets the same answers, and the keychain is not asked.
    memory.set_mode(MemoryMode::Unavailable);
    assert!(memory.get(&ftp).expect("answered").is_none());
    assert_eq!(memory.delete(&ftp), Ok(()));

    // The system's keychain gives the same without being touched: this passes where there is none, and with any id.
    for id in [ID, "", "../x"] {
        let ftp = SavedSite {
            id: id.to_owned(),
            ..ftp.clone()
        };

        assert!(KeychainPasswords.get(&ftp).expect("answered").is_none());
        assert_eq!(
            KeychainPasswords.set(&ftp, &password("correct horse")),
            Err(KeychainError::Failed)
        );
        assert_eq!(KeychainPasswords.delete(&ftp), Ok(()));
    }
}

#[test]
fn a_password_is_found_for_the_server_it_was_kept_for_and_for_no_other() {
    let store = MemoryPasswords::new();
    let work = site(ID);

    store.set(&work, &password("correct horse")).expect("kept");

    // The same server, the host in other case: the same entry.
    let same = SavedSite {
        host: "FILES.example".to_owned(),
        name: "Renamed".to_owned(),
        ..work.clone()
    };

    assert_eq!(store.stored(&same).as_deref(), Some("correct horse"));

    for other in [
        SavedSite {
            host: "other.example".to_owned(),
            ..work.clone()
        },
        SavedSite {
            port: None,
            ..work.clone()
        },
        SavedSite {
            user: Some("you".to_owned()),
            ..work.clone()
        },
        SavedSite {
            protocol: RemoteProtocol::Ftps,
            ..work.clone()
        },
    ] {
        assert_eq!(store.stored(&other), None);
        assert!(store.get(&other).expect("answered").is_none());

        // And what is removed for the other is not this one's.
        store.delete(&other).expect("nothing to remove");
        assert_eq!(store.stored(&work).as_deref(), Some("correct horse"));
    }
}

#[test]
fn the_system_keychain_is_not_asked_about_an_id_that_is_not_one() {
    let store = KeychainPasswords;

    for id in ["", "../x", "ABCDEF0123456789ABCDEF0123456789"] {
        let site = site(id);

        assert_eq!(store.get(&site).err(), Some(KeychainError::Failed));
        assert_eq!(store.set(&site, &password("correct horse")), Err(KeychainError::Failed));
        assert_eq!(store.delete(&site), Err(KeychainError::Failed));
    }
}

#[test]
fn the_memory_store_keeps_gives_and_forgets_and_writes_its_calls_down() {
    let store = MemoryPasswords::new();
    let work = site(ID);

    assert!(store.available());
    assert_eq!(
        store
            .get(&work)
            .expect("answered")
            .map(|found| found.as_str().to_owned()),
        None
    );

    store.set(&work, &password("correct horse")).expect("kept");
    assert_eq!(store.stored(&work).as_deref(), Some("correct horse"));
    assert_eq!(
        store.get(&work).expect("answered").expect("kept").as_str(),
        "correct horse"
    );

    store.set(&work, &password("battery staple")).expect("replaced");
    assert_eq!(store.stored(&work).as_deref(), Some("battery staple"));

    store.delete(&work).expect("removed");
    store.delete(&work).expect("nothing to remove is not an error");
    assert_eq!(store.stored(&work), None);
    assert_eq!(store.calls(), ["get", "set", "get", "set", "delete", "delete"]);

    store.seed(&work, "seeded");
    assert_eq!(store.stored(&work).as_deref(), Some("seeded"));
    assert_eq!(store.calls().len(), 6, "seeding and looking are not calls");
}

#[test]
fn the_memory_store_can_be_a_system_with_no_keychain_or_a_locked_one() {
    let store = MemoryPasswords::new();
    let work = site(ID);

    store.seed(&work, "correct horse");
    store.set_mode(MemoryMode::Unavailable);
    assert!(!store.available());
    assert_eq!(store.get(&work).err(), Some(KeychainError::Unavailable));
    assert_eq!(store.set(&work, &password("x")), Err(KeychainError::Unavailable));
    assert_eq!(store.delete(&work), Err(KeychainError::Unavailable));

    store.set_mode(MemoryMode::Failing);
    assert!(store.available());
    assert_eq!(store.get(&work).err(), Some(KeychainError::Failed));
    assert_eq!(store.set(&work, &password("x")), Err(KeychainError::Failed));
    assert_eq!(store.delete(&work), Err(KeychainError::Failed));

    // Nothing changed while it failed, and each call was written down.
    assert_eq!(store.stored(&work).as_deref(), Some("correct horse"));
    assert_eq!(store.calls().len(), 6);
}

/// Needs a keychain that is there and unlocked (a Secret Service on Linux), so it is run by hand:
/// `cargo test -p pairpane_remote real_keychain_round_trip -- --ignored`.
#[test]
#[ignore = "uses the system keychain"]
fn real_keychain_round_trip() {
    let store = KeychainPasswords;
    let id = new_site_id().expect("id");
    let work = site(&id);

    assert!(store.available());
    assert!(store.get(&work).expect("answered").is_none());

    store.set(&work, &password("correct horse")).expect("kept");
    assert_eq!(
        store.get(&work).expect("answered").expect("kept").as_str(),
        "correct horse"
    );

    store.delete(&work).expect("removed");
    store.delete(&work).expect("nothing left to remove");
    assert!(store.get(&work).expect("answered").is_none());
}
