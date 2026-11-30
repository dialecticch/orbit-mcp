/** The combined recovery file is equivalent to the operator private key. */
export interface RecoveryBackup {
  passphrase: string;
  keystore_json: string;
}

export function backupPackage(address: string, backup: RecoveryBackup): string {
  // Validate before offering a download. Preserve the recovery JSON exactly.
  JSON.parse(backup.keystore_json);
  if (!backup.passphrase) throw new Error("Backup passphrase is missing. Keep this page open and retry.");
  return JSON.stringify({
    format: "makinax-operator-backup-v1",
    warning: "Anyone with this file can access the operator key. Store it securely offline.",
    address,
    recovery: "Save keystore_json as a .json file and use passphrase to decrypt it.",
    passphrase: backup.passphrase,
    keystore_json: backup.keystore_json,
  }, null, 2) + "\n";
}

export function downloadBackupPackage(address: string, backup: RecoveryBackup): void {
  const blob = new Blob([backupPackage(address, backup)], { type: "text/plain;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = `orbit-operator-backup-${address}.txt`;
  try {
    document.body.appendChild(link);
    link.click();
  } finally {
    link.remove();
    // Let the browser consume the click before releasing its opaque blob URL.
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }
}
