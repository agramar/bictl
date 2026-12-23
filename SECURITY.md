# Security

Please do not report vulnerabilities in public issues. Use **Report a vulnerability** on the
[Security tab](https://github.com/agramar/bictl/security) of this repository instead.

Leave out real tokens, passwords, server names and site names. The output of `--dry-run` masks secrets, but not the names in
a request.

## Where credentials are

- The session token is in `sessions.json` in the configuration directory. On Linux and macOS, only the user can read the file.
- The secret of a personal access token is stored only after `bictl auth login --remember`, and only in the credential store of
  the operating system. Programs that run as the same user may be able to read it there. `bictl auth logout` deletes it; to be
  sure that nobody can use it any more, revoke the token in Tableau.
- Passwords and JSON web tokens are never stored.

Only the latest release receives fixes.
