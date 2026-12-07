# Deploy VPScope

Use a Debian or Ubuntu VPS with systemd, OpenSSH logging into journald, Git, curl, Docker Engine and the Docker Compose v2 plugin with `up --wait`. The bot runs as UID 65532 in Docker. Two systemd timers collect host data. Fail2ban statistics require the host’s `fail2ban-client status` command to work as root. The host needs outbound access to Telegram, GitHub, Docker Hub, Alpine package mirrors and crates.io. The bot uses Telegram long polling and needs no inbound port. Docker builds the Rust binary on the VPS during installation and updates.

For a fresh VPS, install Docker Engine and its Compose plugin using the [Ubuntu instructions](https://docs.docker.com/engine/install/ubuntu/) or [Debian instructions](https://docs.docker.com/engine/install/debian/). Verify with `docker compose version` and `sudo docker info`.

## 1. Create your bot and get your account ID

Create a bot with `/newbot` in [BotFather](https://t.me/BotFather). Keep its token private. Send a recognizable message to the new bot in a private chat. If you already know your numeric Telegram user ID, skip the lookup below.

In Bash, run the following before starting the bot. Paste the token at the hidden prompt. Match your message to the printed ID. The lookup uses the official Telegram API and requires Python 3.

```bash
read -rsp 'Bot token: ' bot_token
echo
printf 'url = "https://api.telegram.org/bot%s/getUpdates"\n' "$bot_token" |
  curl -fsS --config - |
  python3 -c 'import json,sys; print(*[(m["from"]["id"], m.get("text", "")) for r in json.load(sys.stdin)["result"] if (m := r.get("message")) and m["chat"]["type"] == "private"], sep="\n")'
unset bot_token
```

## 2. Grant the VPS read access to the private repository

Run these commands in a root shell on the VPS. The systemd updater uses the same SSH identity. Use a fresh key for this repository.

```bash
sudo -i
install -d -m 700 /root/.ssh
ssh-keygen -t ed25519 -N '' -f /root/.ssh/vpscope_deploy -C vpscope-readonly
cat /root/.ssh/vpscope_deploy.pub
```

Add the public key in the [repository deploy keys](https://github.com/TheOddKn1ght/vpscope/settings/keys). Leave **Allow write access** unchecked. On the first SSH connection, compare the host fingerprint with [GitHub’s published SSH fingerprints](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/githubs-ssh-key-fingerprints).

Verify and accept GitHub’s host key interactively before the unattended clone. A successful deploy-key check prints the repository name and exits with status 1.

```bash
ssh -T -i /root/.ssh/vpscope_deploy -o IdentitiesOnly=yes git@github.com
```

## 3. Install

In the same root shell, clone the repository. The per-repository SSH command keeps the deploy key available to unattended fetches. The installer prompts for your bot token and numeric user ID. It stores both under `/etc/vpscope/credentials`.

```bash
git clone -c core.sshCommand='ssh -i /root/.ssh/vpscope_deploy -o IdentitiesOnly=yes -o BatchMode=yes -o StrictHostKeyChecking=yes' \
  git@github.com:TheOddKn1ght/vpscope.git /opt/vpscope
/opt/vpscope/deploy/install
```

Send `/start` to open the dashboard. Tap a resource or security button to inspect it. Use **‹ Main menu** to return, or choose `/menu` from Telegram’s **Menu** button beside the message field. CPU percentages and network rates appear after the second sample, about 30 seconds later. Each button edits the same dashboard message. Only your numeric user ID in your own private chat can read statistics or request an update.

| Command | What it shows |
| --- | --- |
| `/menu` | Dashboard with usage meters, expandable trends, and a security snapshot |
| `/status` | Host, uptime, vCPUs, CPU and RAM trends, load, root filesystem |
| `/cpu` | Busiest cores, I/O wait, hypervisor steal, available RAM and swap |
| `/io` | Root capacity and inode usage, interface rates and byte counters |
| `/ssh` | Accepted and failed SSH authentications, methods, recent successful logins and top failed source IPs |
| `/jails` | Active bans, total bans, total failures and example banned addresses per jail |
| `/version` | Running revision and the most recent upstream check |
| `/update` | Confirmation button to fetch, build and activate the latest upstream revision |

Host metrics refresh every 30 seconds. SSH and Fail2ban refresh every five minutes. SSH counts use OpenSSH’s `Accepted` and `Failed` authentication records in the available journal from the past 24 hours. If volume exceeds 10,000 SSH records, the dashboard labels the sample as capped. Fail2ban shows the counters reported by each jail. A single address can count in several jails.

## 4. Update

Use `/update` and confirm, or run `systemctl start vpscope-update.service` as root. For automatic daily checks, enable the optional timer.

```bash
systemctl enable --now vpscope-update.timer
systemctl list-timers 'vpscope-*'
```

The updater fetches `main` from the saved repository URL and accepts fast-forward revisions. It builds and tests the candidate before switching. It verifies a successful Telegram poll before promoting the new host collector. If the replacement fails its health check, the updater starts the previous bot image. Check progress with `/version` or `journalctl -fu vpscope-update.service`. A build can take several minutes on a small VPS.

Automatic updates deploy the bot and collector from the fetched Git revision. For new installer, Compose or systemd definitions, refresh the root-owned checkout and rerun the installer.

```bash
git -C /opt/vpscope pull --ff-only origin main
/opt/vpscope/deploy/install
```

## Diagnostics

```bash
systemctl status vpscope-update.path vpscope-sample.timer vpscope-security.timer
journalctl -u vpscope-update.service -u 'vpscope-collect@*' -n 60 --no-pager
docker logs --tail 60 "$(docker ps -aq --filter label=com.docker.compose.service=bot --filter label=com.docker.compose.project=vpscope)"
fail2ban-client status
```

A stale timestamp indicates an overdue collector sample. If bot startup fails, check the token, outbound HTTPS and whether another poller or webhook is using the same bot. If Fail2ban is unavailable, the other dashboard pages still work.
