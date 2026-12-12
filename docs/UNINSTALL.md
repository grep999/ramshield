# Uninstall

Use the script — it keeps config/WAL by default and asks before deleting them:

```bash
sudo scripts/uninstall.sh            # binaries + unit, keep state
sudo scripts/uninstall.sh --purge    # also delete config + WAL (confirmation required)
./scripts/uninstall.sh --user        # user install
```

Manual equivalent, if the script is unavailable:

```bash
sudo systemctl stop ramshield 2>/dev/null || true
sudo systemctl disable ramshield 2>/dev/null || true
sudo rm -f /etc/systemd/system/ramshield.service
sudo systemctl daemon-reload
sudo rm -f /usr/local/bin/ramshield /usr/local/bin/ramshield-cli
```

Config, WAL and snapshots under your chosen data dir are left in place. Delete them only after a verified backup.
