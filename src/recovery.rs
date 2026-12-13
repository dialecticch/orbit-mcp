//! User-controlled recovery download. Secret material never enters MCP replies.
use std::path::Path;

use alloy::primitives::Address;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyIdentity {
    pub role: String,
    pub address: Address,
    pub keystore_sha256: String,
}

#[derive(Serialize, Deserialize)]
struct Delivery {
    id: String,
    #[serde(default)]
    id_hashed: bool,
    /// Per-backup salt for the stored code hash. Absent on older backups, whose 64-hex codes are
    /// unsalted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    salt: Option<String>,
    #[serde(default)]
    encrypted_file: bool,
    #[serde(default)]
    private_file: bool,
    keys: Vec<KeyIdentity>,
    downloaded_unix: i64,
    saved_by_user: bool,
}

/// The user's own decision to save the backup later. It attests nothing about storage (unlike
/// `Delivery.saved_by_user`), so it carries no code and proves no file. It records the key
/// identities it was given for: a postponement never covers a key the user was not shown.
#[derive(Serialize, Deserialize)]
struct Deferral {
    keys: Vec<KeyIdentity>,
    deferred_unix: i64,
}

fn identities(state: &Path) -> Result<Vec<KeyIdentity>, String> {
    let mut keys = Vec::new();
    for role in ["operator", "guardian"] {
        let file = state.join("keystore").join(format!("{role}.json"));
        if !file
            .try_exists()
            .map_err(|_| "Could not inspect recovery files")?
        {
            continue;
        }
        let address = crate::settings::keystore_recorded_address(&file)
            .ok_or_else(|| format!("The {role} keystore has no readable public address"))?;
        let raw = std::fs::read(&file)
            .map_err(|_| format!("Could not read the encrypted {role} keystore"))?;
        keys.push(KeyIdentity {
            role: role.into(),
            address,
            keystore_sha256: hex::encode(Sha256::digest(&raw)),
        });
    }
    Ok(keys)
}

fn delivery_path(state: &Path) -> std::path::PathBuf {
    state.join("recovery-delivery.json")
}

fn deferral_path(state: &Path) -> std::path::PathBuf {
    state.join("recovery-deferred.json")
}

/// `Ok(None)` means no postponement was ever recorded. `Err` means one exists and could not be
/// read: an unreadable record leaves the step required and must never be reported as "the user
/// never asked to wait".
fn read_deferral(state: &Path) -> Result<Option<Deferral>, ()> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    // Same hardening as `read_delivery`: O_NOFOLLOW so a symlink cannot redirect the read,
    // O_NONBLOCK so a fifo cannot hang it, and the size checked from the metadata before anything
    // is read, since `status()` sits on the authenticated owner route and the onboarding path.
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(deferral_path(state))
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    let metadata = file.metadata().map_err(|_| ())?;
    if !metadata.is_file() || metadata.len() > 65_536 {
        return Err(());
    }
    let mut raw = Vec::new();
    file.take(65_537).read_to_end(&mut raw).map_err(|_| ())?;
    serde_json::from_slice(&raw).map(Some).map_err(|_| ())
}

/// A postponement is spent the moment the backup is actually saved; keeping it would silence a
/// later ask about a bundle the acknowledgement never covered.
fn clear_deferral(state: &Path) {
    let _ = std::fs::remove_file(deferral_path(state));
}

fn mutation_lock(state: &Path) -> Result<crate::file_lock::ExclusiveFileLock, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(state.join("recovery-operation.lock"))
        .map_err(|_| "Recovery lock unavailable")?;
    if !file
        .metadata()
        .map_err(|_| "Recovery lock unavailable")?
        .is_file()
    {
        return Err("Recovery lock must be a regular file".into());
    }
    // Closing the owned descriptor releases the cross-process lock, including on crash.
    match crate::file_lock::ExclusiveFileLock::try_lock(file) {
        Ok(Some(lock)) => Ok(lock),
        _ => Err(
            "Another recovery operation is active; check saved backup status before retrying"
                .into(),
        ),
    }
}

fn read_delivery(state: &Path) -> Result<Delivery, String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let mut raw = Vec::new();
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(delivery_path(state))
        .map_err(|_| "No readable recovery delivery recorded")?;
    let metadata = file
        .metadata()
        .map_err(|_| "Recovery delivery could not be inspected")?;
    if !metadata.is_file() || metadata.len() > 65_536 {
        return Err("Recovery delivery must be a bounded regular file".into());
    }
    file.take(65_537)
        .read_to_end(&mut raw)
        .map_err(|_| "Recovery delivery could not be read")?;
    if raw.len() > 65_536 {
        return Err("Recovery delivery is invalid".into());
    }
    serde_json::from_slice(&raw).map_err(|_| "Recovery delivery is invalid".into())
}

fn delivery_revision(record: &Delivery) -> String {
    hex::encode(Sha256::digest(
        serde_json::to_vec(record).expect("delivery contains only JSON primitives"),
    ))
}

fn browser_eligible(record: &Delivery, keys: &[KeyIdentity]) -> bool {
    record.id_hashed
        && !record.private_file
        && !record.encrypted_file
        && !record.saved_by_user
        && !keys.is_empty()
        && record.keys == keys
}

/// Non-secret metadata for the authenticated owner page. Private-file exports
/// retain their separate downloaded-code proof and are never browser-resumable.
pub fn browser_status(state: &Path) -> serde_json::Value {
    let record = read_delivery(state).ok();
    let keys = identities(state).ok();
    let eligible = record
        .as_ref()
        .zip(keys.as_ref())
        .is_some_and(|(record, keys)| browser_eligible(record, keys));
    let saved = record
        .as_ref()
        .zip(keys.as_ref())
        .is_some_and(|(record, keys)| record.saved_by_user && record.keys == *keys);
    let reason = if eligible {
        None
    } else if saved {
        Some("This backup is already confirmed.")
    } else if record
        .as_ref()
        .is_some_and(|record| record.private_file || record.encrypted_file)
    {
        Some("This backup was exported to a private file. Confirm it using the code in that file.")
    } else if keys.is_none() {
        Some("Current key identities could not be checked. Check saved backup status again.")
    } else if delivery_path(state).exists() {
        Some(
            "The recorded delivery does not match the current keys or cannot be read. Check saved backup status or save a current backup before confirming.",
        )
    } else {
        None
    };
    serde_json::json!({"can_acknowledge":eligible,"saved_by_user":saved,
        "reason":reason,
        "retryable":keys.is_none() || (record.is_none() && delivery_path(state).exists()),
        "delivery_revision":record.as_ref().filter(|_|eligible).map(delivery_revision),
        "downloaded_unix":record.as_ref().filter(|_|eligible).map(|record|record.downloaded_unix),
        // Which keys this computer keeps (roles only): the page offers copies only of those.
        "roles":keys.as_ref().map(|keys|keys.iter().map(|k|k.role.clone()).collect::<Vec<_>>())})
}

/// Human-only continuation, never exposed through MCP. The revision is a
/// current-delivery comparison token, not evidence of the user's offline save.
pub fn acknowledge_browser(state: &Path, revision: &str) -> Result<(), String> {
    let _lock = mutation_lock(state)?;
    let mut record = read_delivery(state)?;
    if !browser_eligible(&record, &identities(state)?) || delivery_revision(&record) != revision {
        return Err("The backup delivery changed or no longer matches these keys. Check saved backup status and confirm only the current backup.".into());
    }
    record.saved_by_user = true;
    crate::perms::write_private(
        &delivery_path(state),
        &serde_json::to_vec(&record).map_err(|_| "Could not encode acknowledgement")?,
    )
    .map_err(|_| "Could not save recovery acknowledgement")?;
    clear_deferral(state);
    Ok(())
}

const SAVE_NOW: &str = "The owner saves the recovery backup on the authenticated owner page (once a Safe is set up, its download asks for the owner's wallet signature) or in their own private terminal. In the terminal they run orbit-mcp recovery-export --output <private-file.json>, type the confirmation it asks for, and privately copy or save the file to their password manager. You cannot run it for them: it refuses without a person typing at a terminal. A host private download is another option. The bundle includes encrypted keystores and their passwords, so treat the whole file as secret. Optional --recipient adds encryption; it is not required. Keep contents and bearer URLs out of chat and logs. Confirm saved_by_user only after the owner has actually saved it; creating a file alone is not acknowledgement. Setup never waits for it: ask for it once setup is done. If the user says they will do it later, call defer_recovery_backup for that choice; never call it for them.";

const SAVED: &str = "The recovery backup is saved; nothing more to ask.";
const SAVE_IN_WIZARD: &str = "The setup page asks the owner to save the recovery backup and confirms it there. Do not ask for it in chat; relay tell_the_user if the user asks.";
const TELL_SAVED: &str = "Your recovery backup is saved.";
const TELL_IN_WIZARD: &str = "Your setup page will ask you to save your recovery backup. Keep it somewhere safe, like a password manager.";
const TELL_POSTPONED: &str = "You chose to save your recovery backup later. Until you do, your keys exist only on this computer.";
const TELL_SAVE_NOW: &str = "Save your recovery backup somewhere safe, like a password manager. If you save it from your setup page, confirm it there; if you save it on this computer, open it and tell me the confirmation code written in it.";

const SAVE_NOW_AFTER_UNREADABLE_DEFERRAL: &str = " A record that this step was postponed exists on this host and could not be read, so the backup is being asked for again rather than assumed to be waiting.";

/// Deliberately not softened: the step no longer blocks, so this sentence is the only thing
/// carrying what is at stake. Relayed as it stands, so it is worded for the user; how to save it
/// later is in the chat `next` when asked.
const POSTPONED: &str = "The user chose to save this backup later, so nothing in setup is waiting on it. It is still unsaved, and this computer is the only place the agent's keys exist: if it is lost, they are lost with it. When the user is ready they can save it from their Orbit setup page, or on this computer (also over a remote connection), and then give you the confirmation code written in it. Postponing is not saving: do not report this step as done, and never put the backup in chat.";

/// Acknowledgement is a user's attestation, not proof of their storage device.
///
/// `required` is a policy answer, not "managed keys exist".
pub fn status(state: &Path) -> serde_json::Value {
    let keys = match identities(state) {
        Ok(keys) => keys,
        Err(error) => {
            return serde_json::json!({"required":true,"saved_by_user":false,"error":error});
        }
    };
    let saved = read_delivery(state)
        .ok()
        .is_some_and(|record| record.saved_by_user && record.keys == keys);
    let deferral = read_deferral(state);
    let postponed =
        !saved && !keys.is_empty() && matches!(&deferral, Ok(Some(record)) if record.keys == keys);
    let delivery = "private_browser_or_terminal";
    // With the wizard chosen, the setup page asks for the backup and confirms it; the agent never
    // sends the user to a terminal for it.
    let wizard =
        crate::onboard::surface::load(state) == Some(crate::onboard::surface::Surface::Wizard);
    let next = if saved {
        SAVED.to_owned()
    } else if postponed {
        POSTPONED.to_owned()
    } else if wizard {
        SAVE_IN_WIZARD.to_owned()
    } else if deferral.is_err() {
        format!("{SAVE_NOW}{SAVE_NOW_AFTER_UNREADABLE_DEFERRAL}")
    } else {
        SAVE_NOW.to_owned()
    };
    // What the agent says to the user, in plain words.
    let tell_the_user = if keys.is_empty() {
        None
    } else if saved {
        Some(TELL_SAVED)
    } else if postponed {
        Some(TELL_POSTPONED)
    } else if wizard {
        Some(TELL_IN_WIZARD)
    } else {
        Some(TELL_SAVE_NOW)
    };
    serde_json::json!({
        "required": !keys.is_empty() && !postponed,
        "saved_by_user": saved, "keys": keys,
        "deferred": postponed,
        "deferred_unix": match &deferral {
            Ok(Some(record)) if postponed => Some(record.deferred_unix),
            _ => None,
        },
        "can_defer": !keys.is_empty() && !saved && !postponed,
        // The backup never blocks setup; it is asked once setup is done.
        "blocks_setup": false,
        "ask_after_setup": true,
        "delivery": delivery, "next": next, "tell_the_user": tell_the_user,
        "acknowledgement": "user attestation; Orbit cannot inspect the user's offline storage",
    })
}

/// Record the USER's decision to save the backup later. Asserts nothing about
/// storage, so it needs no code and no file — which is also why it must never
/// be called to get past the step on the user's behalf.
pub fn defer(state: &Path) -> Result<serde_json::Value, String> {
    let _lock = mutation_lock(state)?;
    let keys = identities(state)?;
    if keys.is_empty() {
        return Err(
            "No managed operator or guardian keys exist on this host, so there is no recovery backup to postpone"
                .into(),
        );
    }
    if read_delivery(state)
        .ok()
        .is_some_and(|record| record.saved_by_user && record.keys == keys)
    {
        return Err("This recovery backup is already confirmed as saved".into());
    }
    let record = Deferral {
        keys,
        deferred_unix: chrono::Utc::now().timestamp(),
    };
    crate::perms::write_private(
        &deferral_path(state),
        &serde_json::to_vec(&record).map_err(|_| "Could not encode the postponement")?,
    )
    .map_err(|_| "Could not record the postponement")?;
    Ok(status(state))
}

/// Called only by the authenticated human download route. Returns bytes to
/// that browser; never expose this function as an agent tool.
pub fn download(state: &Path) -> Result<(String, Vec<u8>), String> {
    let _lock = mutation_lock(state)?;
    download_locked(state, false, false)
}

fn download_locked(
    state: &Path,
    private_file: bool,
    encrypted_file: bool,
) -> Result<(String, Vec<u8>), String> {
    let keys = identities(state)?;
    if keys.is_empty() {
        return Err("No managed operator or guardian keys exist on this host".into());
    }
    // DIA-3421: the backup holds the keys on this computer. A guardian kept on another device has
    // no key here, so the agent's key alone is a complete backup. A key added later changes the
    // key list, which makes the backup required again (`status`).
    let mut entries = Vec::new();
    for key in &keys {
        let dir = state.join("keystore");
        let keystore = dir.join(format!("{}.json", key.role));
        let passphrase =
            std::fs::read_to_string(dir.join(format!("{}.pass", key.role))).map_err(|_| {
                format!(
                    "Could not read the {} recovery passphrase; nothing was delivered",
                    key.role
                )
            })?;
        let passphrase = passphrase.trim();
        let signer =
            alloy::signers::local::PrivateKeySigner::decrypt_keystore(&keystore, passphrase)
                .map_err(|_| {
                    format!(
                        "The {} recovery pair cannot be decrypted; nothing was delivered",
                        key.role
                    )
                })?;
        if signer.address() != key.address {
            return Err(format!("The {} recovery address does not match", key.role));
        }
        let raw = std::fs::read(&keystore).map_err(|_| "Could not read recovery keystore")?;
        if hex::encode(Sha256::digest(&raw)) != key.keystore_sha256 {
            return Err("Keys changed during recovery export; retry the download".into());
        }
        let json: serde_json::Value =
            serde_json::from_slice(&raw).map_err(|_| "Invalid keystore JSON")?;
        entries.push(serde_json::json!({"role":key.role,"address":key.address,"keystore":json,"passphrase":passphrase}));
    }
    let id = confirmation_code();
    let salt = {
        use rand::RngCore;
        let mut raw = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut raw);
        hex::encode(raw)
    };
    let body = serde_json::to_vec_pretty(&serde_json::json!({
        "format":"makinax-recovery-v1",
        "warning":"Anyone with this file can access these keys. Store it securely offline.",
        "recovery":"Save each keystore object as a JSON file and decrypt with its paired passphrase.",
        "keys":entries,
    })).map_err(|_| "Could not encode recovery backup")?;
    // Another copy of the same keys never undoes the earlier "I've saved it". The acknowledgement
    // is bound to the key identities (address and keystore digest); while those are unchanged the
    // saved copy still restores them, so a second download keeps it. New or changed keys need their
    // own.
    let already_saved = read_delivery(state)
        .ok()
        .is_some_and(|record| record.saved_by_user && record.keys == keys);
    let record = Delivery {
        id: code_digest(Some(&salt), &id),
        id_hashed: true,
        salt: Some(salt),
        encrypted_file,
        private_file,
        keys,
        downloaded_unix: chrono::Utc::now().timestamp(),
        saved_by_user: already_saved,
    };
    crate::perms::write_private(
        &delivery_path(state),
        &serde_json::to_vec(&record).map_err(|_| "Could not record download")?,
    )
    .map_err(|_| "Could not record recovery download")?;
    Ok((id, body))
}

/// The code a person reads out of their backup: eight characters from an alphabet without
/// look-alikes, as `XXXX-XXXX` (about 40 bits; it proves the file was opened, it is not a secret).
fn confirmation_code() -> String {
    use rand::Rng;
    const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
    let mut rng = rand::thread_rng();
    let mut code: String = (0..8)
        .map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char)
        .collect();
    code.insert(4, '-');
    code
}

/// The stored hash of a code: salted per backup (the salt is not a secret; it
/// keeps one precomputed table from matching every backup). An unsalted
/// digest is an earlier release's.
fn code_digest(salt: Option<&str>, code: &str) -> String {
    match salt {
        Some(salt) => hex::encode(Sha256::digest(
            format!("{salt}:{}", canonical_code(code)).as_bytes(),
        )),
        None => hex::encode(Sha256::digest(code.as_bytes())),
    }
}

/// The stored form of a typed code: letters and digits, upper case, with the
/// dash back in its place.
fn canonical_code(typed: &str) -> String {
    let mut c: String = typed
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if c.len() == 8 {
        c.insert(4, '-');
    }
    c
}

pub fn acknowledge(state: &Path, id: &str) -> Result<(), String> {
    let _lock = mutation_lock(state)?;
    acknowledge_locked(state, id)
}
fn acknowledge_locked(state: &Path, id: &str) -> Result<(), String> {
    let mut record = read_delivery(state)?;
    // A short code, typed with any case or spacing. A delivery with a 64-hex code still matches as
    // typed.
    let matches = if record.id_hashed {
        match record.salt.as_deref() {
            Some(salt) => code_digest(Some(salt), id) == record.id,
            None => [id.trim().to_owned(), canonical_code(id)]
                .iter()
                .any(|c| hex::encode(Sha256::digest(c.as_bytes())) == record.id),
        }
    } else {
        record.id == id
    };
    if !matches || record.keys != identities(state)? {
        return Err(
            "This acknowledgement does not match the current downloaded keys; download them again"
                .into(),
        );
    }
    record.saved_by_user = true;
    crate::perms::write_private(
        &delivery_path(state),
        &serde_json::to_vec(&record).map_err(|_| "Could not record acknowledgement")?,
    )
    .map_err(|_| "Could not save recovery acknowledgement")?;
    clear_deferral(state);
    Ok(())
}

/// What the owner types to confirm a terminal export.
pub const EXPORT_WORD: &str = "export";

/// Why a terminal export did not run: no person at an interactive terminal.
pub const NOT_AT_TERMINAL: &str = "recovery-export writes your agent's keys and their passphrases to a file, so it runs only when you type the confirmation yourself at a terminal. Nothing was written. Run it in your own terminal window (over ssh is fine), or save the backup from your owner page, which asks for your wallet's signature once your Safe is set up. Your agent cannot run this for you.";

/// Why a terminal export did not run: the answer was not [`EXPORT_WORD`].
pub const NOT_CONFIRMED: &str = "That wasn't the confirmation, so nothing was written. Run the command again and type the word it asks for.";

/// A terminal export needs a person at an interactive terminal (stdin and stdout both a terminal) who
/// types [`EXPORT_WORD`]. Without one, nothing is asked and nothing is written.
///
/// This is friction, not isolation: a program with a shell can allocate a pseudo-terminal and type the
/// word. Separating the keys from the agent needs Orbit running as its own OS user.
pub fn confirm_at_terminal(
    stdin_is_tty: bool,
    stdout_is_tty: bool,
    output: &Path,
    ask: impl FnOnce(&str) -> std::io::Result<String>,
) -> Result<(), &'static str> {
    if !crate::cli::at_terminal(stdin_is_tty, stdout_is_tty) {
        return Err(NOT_AT_TERMINAL);
    }
    let prompt = format!(
        "This writes both agent keys and their passphrases to {}. Anyone with that file controls the keys.\nType {EXPORT_WORD} to continue: ",
        output.display()
    );
    match ask(&prompt) {
        Ok(answer) if answer.trim() == EXPORT_WORD => Ok(()),
        _ => Err(NOT_CONFIRMED),
    }
}

/// Write a private downloadable backup, optionally wrapped in age encryption.
/// The plain bundle contains encrypted keystores AND their paired passwords;
/// it enables access to the keys and must never be returned through MCP/chat.
pub fn export_private(
    state: &Path,
    recipient: Option<&str>,
    output: &Path,
) -> Result<serde_json::Value, String> {
    use std::io::Write;
    let _lock = mutation_lock(state)?;
    let public = recipient.map(|value| value.parse::<age::x25519::Recipient>()
        .map_err(|_| "Provide an age1 public recipient from the user's device, or omit --recipient for private file delivery.")).transpose()?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(output)
        .map_err(|_| "Choose a new private output file")?;
    let result = (|| {
        let (id, bytes) = download_locked(state, true, public.is_some())?;
        let mut bundle: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| "Could not prepare encrypted backup")?;
        // The person reads "confirmation_code"; the tool argument keeps its name.
        bundle["confirmation_code"] = serde_json::json!(id);
        bundle["acknowledgement_code"] = serde_json::json!(id);
        let plaintext =
            serde_json::to_vec_pretty(&bundle).map_err(|_| "Could not encode encrypted backup")?;
        let contents = match public.as_ref() {
            Some(public) => {
                age::encrypt(public, &plaintext).map_err(|_| "Could not encrypt recovery backup")?
            }
            None => plaintext,
        };
        file.write_all(&contents)
            .and_then(|_| file.sync_all())
            .map_err(|_| "Could not save encrypted backup")?;
        let mut delivery = read_delivery(state)?;
        if delivery.id != code_digest(delivery.salt.as_deref(), &id) {
            return Err("A newer recovery delivery replaced this export; retry".into());
        }
        delivery.encrypted_file = public.is_some();
        delivery.private_file = true;
        crate::perms::write_private(
            &delivery_path(state),
            &serde_json::to_vec(&delivery).map_err(|_| "Could not encode delivery receipt")?,
        )
        .map_err(|_| "Could not save delivery receipt")?;
        Ok(serde_json::json!({
            "backup_file": output, "encrypted_file": public.as_ref().map(|_| output),
            "transport_encrypted": public.is_some(), "recipient": recipient, "saved_by_user": delivery.saved_by_user,
            "warning": "Anyone with the unwrapped backup can access these keys. Store it securely.",
            "next": if public.is_some() {
                "The user can retrieve the encrypted file through their private terminal or private download, decrypt and save it securely, then tell you the confirmation code written in it; pass it as acknowledgement_code to acknowledge_recovery_backup with saved_by_user=true. Never send its contents in chat."
            } else {
                "The user can privately view or copy this backup in their terminal, or retrieve it through a private download, and save it securely, then tell you the confirmation code written in it; pass it as acknowledgement_code to acknowledge_recovery_backup with saved_by_user=true. Never send its contents in chat."
            }
        }))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(output);
    }
    result
}

pub fn acknowledge_encrypted(state: &Path, code: &str) -> Result<(), String> {
    let _lock = mutation_lock(state)?;
    let record = read_delivery(state)?;
    if !(record.private_file || record.encrypted_file) || !record.id_hashed {
        return Err(
            "Chat acknowledgement requires the code from the user's downloaded recovery file"
                .into(),
        );
    }
    acknowledge_locked(state, code)
}

#[cfg(test)]
mod terminal_export_tests {
    use super::*;

    /// Without a person typing at a terminal, nothing is asked and nothing is written.
    #[test]
    fn a_terminal_export_needs_a_tty_and_the_typed_word() {
        let out = Path::new("/private/backup.json");
        let never = |_: &str| -> std::io::Result<String> { panic!("must not ask") };
        for (stdin, stdout) in [(false, false), (true, false), (false, true)] {
            assert_eq!(
                confirm_at_terminal(stdin, stdout, out, never),
                Err(NOT_AT_TERMINAL)
            );
        }
        for wrong in ["", "yes", "EXPORT", "export now", "y"] {
            assert_eq!(
                confirm_at_terminal(true, true, out, |_| Ok(wrong.to_string())),
                Err(NOT_CONFIRMED),
                "{wrong:?}"
            );
        }
        assert_eq!(
            confirm_at_terminal(true, true, out, |_| Err(
                std::io::ErrorKind::UnexpectedEof.into()
            )),
            Err(NOT_CONFIRMED)
        );
        // Positive control.
        let mut asked = String::new();
        assert_eq!(
            confirm_at_terminal(true, true, out, |p| {
                asked = p.to_string();
                Ok("export\n".into())
            }),
            Ok(())
        );
        assert!(asked.contains("/private/backup.json") && asked.contains("passphrases"));
        assert!(
            NOT_AT_TERMINAL.contains("owner page"),
            "the refusal names what to do instead"
        );
    }

    /// The agent is told the owner runs the export; it is never invited to run it.
    #[test]
    fn the_agent_is_told_it_cannot_run_the_export() {
        assert!(
            SAVE_NOW.contains("You cannot run it for them"),
            "{SAVE_NOW}"
        );
        assert!(!SAVE_NOW.contains("With terminal access"), "{SAVE_NOW}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provision_both(state: &Path) {
        let config = state.join("config.toml");
        std::fs::write(&config, "[mcp]\n").unwrap();
        for role in ["operator", "guardian"] {
            crate::keystore_wizard::provision(
                &state.join("keystore"),
                crate::keystore_wizard::parse_role(Some(role)).unwrap(),
                None,
                &config,
                1,
            )
            .unwrap();
        }
    }

    /// Setup's "I've saved it", then Settings > Recovery > Download backup again: the second copy
    /// must not bring back "Save your backup". A key created afterwards is a different backup and
    /// needs its own.
    #[test]
    fn a_second_download_of_the_same_keys_keeps_it_saved() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        provision_both(state);
        download(state).unwrap();
        let revision = browser_status(state)["delivery_revision"]
            .as_str()
            .unwrap()
            .to_owned();
        acknowledge_browser(state, &revision).unwrap();
        assert_eq!(status(state)["saved_by_user"], true);
        for _ in 0..2 {
            download(state).unwrap();
            let after = status(state);
            assert_eq!(
                after["saved_by_user"], true,
                "a spare copy is not an unsaved backup"
            );
            assert_eq!(after["required"], true);
            assert_eq!(after["next"], SAVED);
            assert_eq!(
                browser_status(state)["reason"],
                "This backup is already confirmed."
            );
        }
        // Before any acknowledgement, a download alone is never "saved".
        let fresh = tempfile::tempdir().unwrap();
        provision_both(fresh.path());
        download(fresh.path()).unwrap();
        download(fresh.path()).unwrap();
        assert_eq!(status(fresh.path())["saved_by_user"], false);
        // New keys: the earlier acknowledgement doesn't cover them.
        let key_path = state.join("keystore/guardian.json");
        let mut changed = std::fs::read(&key_path).unwrap();
        changed.push(b' ');
        std::fs::write(&key_path, changed).unwrap();
        assert_eq!(status(state)["saved_by_user"], false);
    }

    /// What the agent relays follows the chosen surface and is plain; a saved backup says so.
    #[test]
    fn recovery_words_follow_the_surface_and_stay_plain() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        provision_both(state);
        let chat = status(state);
        let tell = chat["tell_the_user"].as_str().unwrap();
        assert!(tell.contains("password manager"), "{tell}");
        assert!(tell.contains("confirmation code"), "{tell}");
        for technical in [
            "acknowledgement",
            "recovery-export",
            "terminal",
            "RPC",
            "_",
            "/",
        ] {
            assert!(!tell.contains(technical), "{technical}: {tell}");
        }
        crate::onboard::surface::record(state, crate::onboard::surface::Surface::Wizard).unwrap();
        let wizard = status(state);
        let next = wizard["next"].as_str().unwrap();
        assert!(next.contains("setup page"), "{next}");
        for chat_only in ["recovery-export", "terminal", "acknowledge_recovery_backup"] {
            assert!(!next.contains(chat_only), "{chat_only}: {next}");
        }
        assert!(
            wizard["tell_the_user"]
                .as_str()
                .unwrap()
                .contains("setup page")
        );
        // Saved: nothing more to ask, whatever the surface.
        let (id, _) = download(state).unwrap();
        acknowledge(state, &id).unwrap();
        let saved = status(state);
        assert_eq!(saved["saved_by_user"], true);
        assert!(saved["next"].as_str().unwrap().contains("saved"), "{saved}");
        assert!(!saved["next"].as_str().unwrap().contains("recovery-export"));
    }

    /// The backup never blocks setup, in every state, and the words never say it is needed before
    /// deployment.
    #[test]
    fn the_backup_never_blocks_setup_and_is_asked_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let empty = status(state);
        assert_eq!(empty["blocks_setup"], false, "{empty}");
        assert_eq!(empty["ask_after_setup"], true, "{empty}");
        provision_both(state);
        let unsaved = status(state);
        assert_eq!(unsaved["blocks_setup"], false, "{unsaved}");
        assert_eq!(unsaved["ask_after_setup"], true, "{unsaved}");
        let next = unsaved["next"].as_str().unwrap();
        assert!(!next.contains("before deployment"), "{next}");
        assert!(next.contains("once setup is done"), "{next}");
        assert!(next.contains("never call it for them"), "{next}");
        defer(state).unwrap();
        assert_eq!(status(state)["blocks_setup"], false);
    }

    /// The confirmation code a person reads out of their backup is short and unambiguous, and
    /// typing it with other case or spacing works.
    #[test]
    fn the_confirmation_code_is_short_and_forgiving() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        provision_both(state);
        let (id, _) = download(state).unwrap();
        const ALPHABET: &str = "ABCDEFGHJKMNPQRSTUVWXYZ23456789";
        let (a, b) = id.split_once('-').unwrap_or_else(|| panic!("{id}"));
        assert!(
            a.len() == 4
                && b.len() == 4
                && a.chars().chain(b.chars()).all(|c| ALPHABET.contains(c)),
            "{id}"
        );
        let typed = format!(" {} ", id.to_lowercase().replace('-', " "));
        acknowledge(state, &typed).unwrap();
        assert_eq!(status(state)["saved_by_user"], true);
    }

    /// The stored hash of a code is salted per backup, and a backup with a 64-hex unsalted code
    /// still confirms as typed.
    #[test]
    fn confirmation_codes_are_salted_and_legacy_codes_still_match() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        provision_both(state);
        let (code, _) = download(state).unwrap();
        let record = read_delivery(state).unwrap();
        assert_ne!(
            record.id,
            hex::encode(Sha256::digest(code.as_bytes())),
            "salted"
        );
        assert!(record.salt.is_some());

        let legacy = "0fc91d31aa269f8be182dbb9a447527b67dd38a5d2661741d678253d90e2104f";
        let mut old = record;
        old.salt = None;
        old.id = hex::encode(Sha256::digest(legacy.as_bytes()));
        crate::perms::write_private(&delivery_path(state), &serde_json::to_vec(&old).unwrap())
            .unwrap();
        assert!(acknowledge(state, "not-it").is_err());
        acknowledge(state, &format!(" {legacy} ")).unwrap();
        assert_eq!(status(state)["saved_by_user"], true);
    }

    /// A backup saved from the setup page has no code in the file (the page confirms it), so the
    /// plain ask covers both.
    #[test]
    fn the_plain_backup_ask_never_asks_for_a_code_the_file_may_not_have() {
        let dir = tempfile::tempdir().unwrap();
        provision_both(dir.path());
        let tell = status(dir.path())["tell_the_user"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(tell.contains("setup page, confirm it there"), "{tell}");
        assert!(tell.contains("on this computer"), "{tell}");
    }

    /// The step stops blocking and nothing else changes: the backup is still unsaved, still says
    /// so, and the sentence that says so still carries what is at stake.
    #[test]
    fn postponing_releases_the_gate_without_claiming_the_backup_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        assert!(
            defer(state).is_err(),
            "with no managed keys there is nothing to postpone"
        );
        provision_both(state);

        let before = status(state);
        assert_eq!(before["required"], true);
        assert_eq!(before["deferred"], false);
        assert_eq!(before["can_defer"], true);
        assert!(
            before["next"]
                .as_str()
                .unwrap()
                .contains("defer_recovery_backup"),
            "the user cannot choose an option nobody tells them about: {before}"
        );

        let after = defer(state).unwrap();
        assert_eq!(after["required"], false, "the gate is what opens");
        assert_eq!(after["deferred"], true);
        assert_eq!(after["saved_by_user"], false, "postponing is not saving");
        assert_eq!(after["can_defer"], false);
        assert!(after["deferred_unix"].is_i64());
        let next = after["next"].as_str().unwrap();
        for owed in ["still unsaved", "setup page", "remote connection"] {
            assert!(
                next.contains(owed),
                "the postponed state must keep saying `{owed}`: {next}"
            );
        }
        assert_eq!(status(state)["required"], false, "it survives a re-read");

        // A key the user was never shown is not covered by what they postponed.
        let key = state.join("keystore/operator.json");
        let original = std::fs::read(&key).unwrap();
        let mut changed = original.clone();
        changed.push(b' ');
        std::fs::write(&key, changed).unwrap();
        assert_eq!(
            status(state)["required"],
            true,
            "the postponement named its keys; different keys means asking again"
        );
        std::fs::write(&key, original).unwrap();
        assert_eq!(status(state)["required"], false);

        // A postponement that is a symlink or a fifo must be refused like the
        // delivery beside it, not followed and not waited on.
        std::fs::remove_file(deferral_path(state)).ok();
        std::os::unix::fs::symlink("/etc/hosts", deferral_path(state)).unwrap();
        assert_eq!(
            status(state)["required"],
            true,
            "a symlinked postponement is not one"
        );
        std::fs::remove_file(deferral_path(state)).unwrap();
        assert_eq!(
            unsafe {
                let path = std::ffi::CString::new(deferral_path(state).to_str().unwrap()).unwrap();
                libc::mkfifo(path.as_ptr(), 0o600)
            },
            0
        );
        assert_eq!(
            status(state)["required"],
            true,
            "a fifo must be refused, not waited on"
        );
        std::fs::remove_file(deferral_path(state)).unwrap();
        defer(state).unwrap();

        // An unreadable record is not an absent one: it must not read as
        // "never postponed" silently, and it must not read as postponed.
        std::fs::write(deferral_path(state), b"{ truncated").unwrap();
        let broken = status(state);
        assert_eq!(broken["required"], true);
        assert_eq!(broken["deferred"], false);
        assert!(
            broken["next"]
                .as_str()
                .unwrap()
                .contains("could not be read"),
            "a record that cannot be read has to say so: {broken}"
        );
        std::fs::remove_file(deferral_path(state)).unwrap();

        // Acknowledgement spends the postponement.
        defer(state).unwrap();
        let (id, _) = download(state).unwrap();
        acknowledge(state, &id).unwrap();
        let saved = status(state);
        assert_eq!(saved["saved_by_user"], true);
        assert_eq!(saved["deferred"], false);
        assert_eq!(
            saved["required"], true,
            "`required` says this host holds keys a backup is owed for; `saved_by_user` is what says it is done"
        );
        assert!(
            !deferral_path(state).exists(),
            "a spent postponement is removed"
        );
        assert!(
            defer(state).is_err(),
            "there is nothing to postpone once it is saved"
        );
    }

    /// DIA-3421: with the guardian kept on another device, the agent's key alone is the backup of
    /// this computer. A guardian key made here later changes the key list, so the saved backup no
    /// longer counts and the step is asked again.
    #[test]
    fn an_operator_only_backup_downloads_and_a_later_guardian_asks_again() {
        let state = tempfile::tempdir().unwrap();
        let config = state.path().join("config.toml");
        std::fs::write(&config, "[mcp]\n").unwrap();
        let make = |role: &str| {
            crate::keystore_wizard::provision(
                &state.path().join("keystore"),
                crate::keystore_wizard::parse_role(Some(role)).unwrap(),
                None,
                &config,
                1,
            )
            .unwrap()
        };
        make("operator");
        let (id, bytes) = download(state.path()).unwrap();
        let bundle: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let roles: Vec<&str> = bundle["keys"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| k["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, ["operator"]);
        // The page hears which keys are kept here, so it offers no guardian copies.
        assert_eq!(
            browser_status(state.path())["roles"],
            serde_json::json!(["operator"])
        );
        acknowledge(state.path(), &id).unwrap();
        assert_eq!(status(state.path())["saved_by_user"], true);
        make("guardian");
        assert_eq!(
            browser_status(state.path())["roles"],
            serde_json::json!(["operator", "guardian"])
        );
        assert_eq!(status(state.path())["saved_by_user"], false);
        assert_eq!(status(state.path())["required"], true);
    }

    #[test]
    fn combined_user_download_restores_both_keys_and_acknowledgement_is_bound() {
        let state = tempfile::tempdir().unwrap();
        let config = state.path().join("config.toml");
        std::fs::write(&config, "[mcp]\n").unwrap();
        for role in ["operator", "guardian"] {
            crate::keystore_wizard::provision(
                &state.path().join("keystore"),
                crate::keystore_wizard::parse_role(Some(role)).unwrap(),
                None,
                &config,
                1,
            )
            .unwrap();
        }
        assert_eq!(status(state.path())["saved_by_user"], false);
        assert!(acknowledge(state.path(), "invented").is_err());
        let (id, bytes) = download(state.path()).unwrap();
        let before = std::fs::read(delivery_path(state.path())).unwrap();
        let browser = browser_status(state.path());
        let revision = browser["delivery_revision"].as_str().unwrap().to_owned();
        assert_eq!(browser["can_acknowledge"], true);
        assert!(!browser.to_string().contains(&id));
        assert_eq!(std::fs::read(delivery_path(state.path())).unwrap(), before);
        {
            let _lock = mutation_lock(state.path()).unwrap();
            assert!(acknowledge_browser(state.path(), &revision).is_err());
            assert!(download(state.path()).is_err());
            assert_eq!(std::fs::read(delivery_path(state.path())).unwrap(), before);
        }
        let bundle: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(bundle["keys"].as_array().unwrap().len(), 2);
        let restore = tempfile::tempdir().unwrap();
        for entry in bundle["keys"].as_array().unwrap() {
            let path = restore
                .path()
                .join(format!("{}.json", entry["role"].as_str().unwrap()));
            crate::perms::write_private(&path, &serde_json::to_vec(&entry["keystore"]).unwrap())
                .unwrap();
            let signer = alloy::signers::local::PrivateKeySigner::decrypt_keystore(
                &path,
                entry["passphrase"].as_str().unwrap(),
            )
            .unwrap();
            assert_eq!(
                serde_json::to_value(signer.address()).unwrap(),
                entry["address"]
            );
            assert!(
                !status(state.path())
                    .to_string()
                    .contains(entry["passphrase"].as_str().unwrap())
            );
        }
        assert_eq!(status(state.path())["saved_by_user"], false);
        acknowledge_browser(state.path(), &revision).unwrap();
        assert_eq!(status(state.path())["saved_by_user"], true);
        // A second copy of the same keys keeps the acknowledgement; the old code and revision are
        // still spent.
        let (new_id, _) = download(state.path()).unwrap();
        assert_ne!(id, new_id);
        assert!(acknowledge(state.path(), &id).is_err());
        assert!(acknowledge_browser(state.path(), &revision).is_err());
        assert_eq!(status(state.path())["saved_by_user"], true);
        assert_eq!(browser_status(state.path())["can_acknowledge"], false);
        // Changed keys are not covered by the earlier acknowledgement.
        let key_path = state.path().join("keystore/operator.json");
        let original_key = std::fs::read(&key_path).unwrap();
        let mut changed_key = original_key.clone();
        changed_key.push(b' ');
        std::fs::write(&key_path, changed_key).unwrap();
        assert_eq!(browser_status(state.path())["can_acknowledge"], false);
        assert_eq!(status(state.path())["saved_by_user"], false);
        std::fs::write(&key_path, original_key).unwrap();

        // Direct private-file delivery uses the same restorable pairs, without
        // requiring the user to create an age key or exposing the code in output.
        let output = state.path().join("private-backup.json");
        // No host capability declaration or recipient ceremony is required.
        let metadata = export_private(state.path(), None, &output).unwrap();
        assert_eq!(browser_status(state.path())["can_acknowledge"], false);
        assert!(
            acknowledge_browser(
                state.path(),
                &delivery_revision(&read_delivery(state.path()).unwrap())
            )
            .is_err()
        );
        assert_eq!(metadata["transport_encrypted"], false);
        // Still the same keys, so a private export keeps it saved too.
        assert_eq!(metadata["saved_by_user"], true);
        assert_eq!(status(state.path())["saved_by_user"], true);
        let file: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&output).unwrap()).unwrap();
        assert_eq!(file["keys"], bundle["keys"]);
        let code = file["acknowledgement_code"].as_str().unwrap();
        assert!(!metadata.to_string().contains(code));
        for entry in file["keys"].as_array().unwrap() {
            assert!(
                !metadata
                    .to_string()
                    .contains(entry["passphrase"].as_str().unwrap())
            );
        }
        assert!(acknowledge_encrypted(state.path(), &new_id).is_err());
        assert!(export_private(state.path(), None, &output).is_err());
        acknowledge_encrypted(state.path(), code).unwrap();
        assert_eq!(status(state.path())["saved_by_user"], true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&output).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        export_private(state.path(), None, &state.path().join("new-backup.json")).unwrap();
        assert!(acknowledge_encrypted(state.path(), code).is_err());
    }

    #[test]
    fn missing_and_corrupt_browser_deliveries_cannot_be_acknowledged() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(browser_status(dir.path())["can_acknowledge"], false);
        assert!(acknowledge_browser(dir.path(), "invented").is_err());
        std::fs::write(delivery_path(dir.path()), b"{corrupt").unwrap();
        assert_eq!(browser_status(dir.path())["can_acknowledge"], false);
        assert!(acknowledge_browser(dir.path(), "invented").is_err());
    }

    #[test]
    fn delivery_reads_refuse_symlinks_and_fifos_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.json");
        std::fs::write(&target, br#"{"id":"canary","id_hashed":true,"keys":[],"downloaded_unix":0,"saved_by_user":false}"#).unwrap();
        std::os::unix::fs::symlink(&target, delivery_path(dir.path())).unwrap();
        assert!(read_delivery(dir.path()).is_err());
        std::fs::remove_file(delivery_path(dir.path())).unwrap();
        use std::os::unix::ffi::OsStrExt;
        let fifo =
            std::ffi::CString::new(delivery_path(dir.path()).as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        assert!(read_delivery(dir.path()).is_err());
    }
}
