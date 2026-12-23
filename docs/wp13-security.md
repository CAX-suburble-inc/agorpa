# WP13 Windows security: who may talk to the service

Status: written 2026-12-22 on branch `wp13-security`. The Windows parts could not be run
on the Linux laptop; they are proven by `.github/workflows/windows-security.yml` on the
Windows runner (see "What the CI job proves"). Nothing below has been run on Windows yet
unless a later note says so.

## 1. What zbus 6.6 really checks over AF_UNIX on Windows

Source: `~/.cargo/registry/src/*/zbus-6.6.0/src/`.

1. `win32.rs:231` `unix_stream_get_peer_pid` asks Windows who is on the other end of the
   socket (`SIO_AF_UNIX_GETPEERPID`). That process ID is reliable.
2. `runtime/io/unix.rs:138-150` `credentials_from_socket` opens that process
   (`win32.rs:73`, `PROCESS_QUERY_LIMITED_INFORMATION`) and its token (`win32.rs:104`,
   `TOKEN_QUERY`) and reads the account SID. If either open fails (for example another
   account's process that the caller may not open), the whole connection fails.
3. `connection/builder.rs:995-1010` (server side, p2p) puts that SID in `client_sid`.
4. The client sends its OWN SID in the SASL `EXTERNAL` line (`handshake/mod.rs:132-140`,
   `sasl_auth_id`).
5. `handshake/server.rs:70-93` `check_external_auth` accepts when
   `client_sid == the SID the client sent`. **It never compares with the server's own
   account.** There is no `user_id` check on Windows (on Unix, `builder.rs:1000` lets
   `.user_id()` pin the account; there is no Windows equivalent).

Conclusion: zbus proves the client is who it says it is, not that it is the service's
account. A different account's program is accepted at the handshake whenever Windows lets
the service open that program's token (in practice a normal user cannot open another
user's process token, so the handshake usually fails with "Access is denied", but this is
an accident of default token permissions, and an administrator's token can be opened by an
administrator service). The old comment in `check_user` ("the handshake fails") was
therefore not a guarantee. The Windows named-pipe rewrite was NOT needed for this: the
socket already gives a reliable caller PID, and the fix is two small checks of our own.

## 2. What was changed

| Where | What |
|---|---|
| `crates/agorpad/src/winacl.rs` | `own_sid()` (the service's account), `restrict(path, folder)` (DACL: only that account and SYSTEM, full access, `P` = nothing inherited, folders pass it on to what is created inside), `same_account()`, `sddl()`. The SDDL text and the account comparison have unit tests that run on Linux. |
| `service.rs` `check_user` (Windows) | every method now compares the caller's SID (from `peer_creds()`) with the service's own SID. A caller with no readable SID is refused. Message: "only the user running AGORPA may ask". |
| `check_helper`, `check_host` (Windows) | now call `check_user` first (they only checked the program path before). |
| accept loop | after the handshake, a connection from another account is closed and not added to the list that receives signals (log line "a program of another account was refused"). |
| `store::private_dir` (Windows) | locks the folder with `winacl::restrict` once per run per folder. Used for the data folder `%APPDATA%\agorpa` (rules, log, `agorpa.db`, and its `-wal`/`-shm`, which inherit it) and for the socket folder. |
| `bind_socket` | locks the socket's folder first (also when `AGORPA_SOCKET` points somewhere else: the parent folder of that path is locked), then binds, then locks the socket file itself; a lock file (`agorpa.lock`, opened with no sharing) stops two copies starting at once. |

Why the Win32 call and not `icacls`: `SetNamedSecurityInfoW` with an SDDL string is about
60 lines, needs no child process (so no PATH or quoting issues, no race while `icacls`
runs), and the SDDL text is unit-testable. `windows-sys` features added to `agorpad`:
`Win32_Security`, `Win32_Security_Authorization` (already the same crate and licence).

`ConvertStringSecurityDescriptorToSecurityDescriptorW` is called with
`D:PAI(A;OICI;FA;;;<our SID>)(A;OICI;FA;;;SY)` for folders and the same without `OICI` for
files. Administrators are not granted anything (an administrator can still take ownership;
that is not something a per-user ACL can stop).

## 3. Probe

`crates/agorpa-link/src/bin/agorpa-probe.rs`: connects with `agorpa_link::connect()` and
calls all 30 methods of `org.cax.Agorpa1` once (one table; compare with the
`#[zbus::interface]` block in `service.rs` when the interface changes). Output lines:
`CONNECT refused: <reason>`, `<method>: refused (<message>)`, `<method>: ANSWERED`,
`<method>: no reply`. Exit 0 if it could not connect or everything was refused, 1 if
anything was answered. `--expect own` is the check for the service's own account (ordinary
methods answered; helper methods refused with the "tray program" message; Chrome host
methods refused with the "Chrome host" message). `ResetRules` and `ClearActivity` delete
data and run only with `--destructive`. Arguments are empty or invalid, so a method that is
answered does nothing harmful.

## 4. What the CI job proves (`windows-security.yml`, `tests/windows-security/run.ps1`)

On `windows-2022`, in this order:

- (a) the real `agorpad --service` runs as the runner user on a temp tree under
  `C:\agorpa-sectest` (so the folders are visible to other accounts and only AGORPA's own
  ACLs can keep them out). The probe as that user: ordinary methods ANSWERED, helper and
  Chrome-host methods refused with AGORPA's messages (item 4 of the task).
- (d) `icacls` output for the socket folder, socket, data folder, `agorpa.db` and every
  file in the data folder is printed and parsed: only the runner's SID, SYSTEM and
  (allowed, not granted) Administrators; no Everyone, Users or Authenticated Users; and
  nothing inherited on the folders and the socket.
- (b) a second local user (random password, never printed, masked) runs the probe
  (`Start-Process -Credential`, else a scheduled task). Required: `CONNECT refused`, exit
  0, and the reason is not "not found".
- (c) the socket folder and file are opened to Everyone, the probe runs as the second user
  again. Required: no method ANSWERED, and the service log or the probe shows the
  connection DID reach the service (otherwise the step fails: it would not have tested
  anything). Either the handshake fails or every method says "only the user running
  AGORPA may ask".
- The second user, its profile and the tree are removed in a final `if: always()` step.

If the runner cannot start a process as the second user, the job FAILS with "CANNOT RUN A
PROGRAM AS THE SECOND USER" instead of passing quietly.

Known limits of the test: it does not run the probe as an administrator account, and it
cannot prove the claim in section 1 about token permissions (only that, with the folder
open, the other account is still not served).

## 5. Review of the Windows `serve()` accept loop and checks

Fixed:

- No account check at all (section 1). Fixed.
- `check_helper` / `check_host` did not check the account. Fixed.
- Data folder was not locked to the account on Windows (`private_dir` only created it).
  Fixed (relies on inheritance for `agorpa.db`; the CI parses it).
- Two copies starting together could each delete the other's socket (check-then-delete).
  Fixed with the lock file.
- Socket file permissions were whatever the folder gave. Fixed (explicit, protected DACL).

Left, with the reason:

- Same-account malware: any program running as the same user can connect, and can set
  `AGORPA_SOCKET`, and is limited only by the tray/host path checks (those stop ordinary
  programs, not malware). Same trade-off as on Linux (see `is_host`); out of scope.
- Process-ID reuse: the exe path in `check_helper`/`check_host` is looked up by PID at call
  time; a PID could in theory be reused between the handshake and the call. Same-account
  only, so low risk.
- Folder creation order: `create_dir_all` then `restrict` leaves a short window where the
  new folder has its parent's access. The socket is created only after the folder is
  locked, so nothing secret is exposed, but `agorpa.db` inside an old (pre-existing,
  unlocked) data folder is covered only once `restrict` has run (at the first store open).
- Junctions and symlinks: if another account could pre-create `%LOCALAPPDATA%\agorpa` as a
  junction, `SetNamedSecurityInfoW` would follow it. `%LOCALAPPDATA%` is per-user, so only
  the same account (or an administrator) can, which is out of scope. A hardening option is
  to check that the folder's owner is our SID before using it.
- A folder that already exists, owned by someone else and without `WRITE_DAC` for us:
  `restrict` fails and the service refuses to start (fail closed).
- Unauthenticated connections have no handshake timeout; a same-account program can hold
  connections open. Denial of service only.
- Path length: AF_UNIX paths are limited to 107 bytes. A very long `%LOCALAPPDATA%` makes
  `bind` fail with the message "socket: ..." and the service does not start; there is no
  fallback path.
- `uid: 0` in `Api` on Windows is unused (`check_user` ignores it).
