# Approvals

The approval prompt, the two flags that answer it for you, and the `--purr` command guard. [Reference index](../reference.md).

## The approval prompt (#14, #15)

Before **every** `bash` call the exact command is shown on stderr:

```text
confirm:
  | bash in /path/to/workspace:
  | cargo test
approve the 2-line, 38-byte request above? [y/N]
```

Every line is marked with `  | ` and the answer line gives the exact size, so a
payload can't hide behind a run of blank lines or padding. Tabs, control
characters and invisible or direction-changing Unicode (zero-width and bidi
controls) are shown as `�` (U+FFFD), and the prompt says so (#36).

On a terminal a short `Approval needed · bash` heading (the tool's name)
takes the place of `confirm:`, and the block replaces the tool's `tool:` line,
so each action is shown once (#94). With color the heading (or `confirm:`) and
the question are bold gold, a color nothing else uses (#78). Also with color, the `  | ` gutter is dim, the tool's
name on the first line is orange and bash's fixed ` in <workspace>:` is dim, so
the command, URL, path or diff is the brightest thing in the block. The same
goes for an `auto-approved` block, whose header is dim and uses the same
terminal gutter as a `tool:` line. On `tool:` lines the input values are normal
weight between dim labels. Piped output is unchanged.

Only `y` or `yes` typed after the prompt appears runs it. Anything else denies it.
EOF or an input error also means unavailable. The model gets a recoverable
`rejected` result and nothing runs. Lines typed before the prompt appeared are
discarded and reported, so type-ahead can never approve a command. Ctrl-C at the
prompt runs nothing, and a prompt the tool stopped waiting on can't be answered.

## `--purr` and `--dangerously-purr` (#68, #69)

By default every approval is asked. Two flags answer approvals for you, for
one run; give one or the other, not both:

| Flag | `web_fetch`, `edit_file`, file reads outside the workspace (#150) | `bash` |
|------|--------------------------------------|--------|
| (none, the default) | ask | ask |
| `--purr` | approved unasked, except home files that may hold credentials | approved unasked, unless the guard flags the command; then it asks |
| `--dangerously-purr` | approved unasked | approved unasked, except a few catastrophic commands; those ask |

`remember` notes and Mr. Pip's own config [never ask](#mr-pips-own-notes-and-config).

- Opt-in per run: never read from config or the environment and never saved.
  A resumed session does not get the flag back; pass it again. Both flags
  need tools (`--no-tools` is an error).
- Each action is still logged. It is shown under
  `auto-approved (--purr):` or `auto-approved (--dangerously-purr):`
  instead of `confirm:`, with the same command text or diff and no question,
  when output is piped or the detail is on (Ctrl-O). By default a terminal
  shows only [a summary](chat.md#tool-activity-on-screen-70) of these (#119):
  commands and fetches as a count, edits by file, and of the crew's only the
  edits. Notes saved by `remember` always show in full.
  Workspace path checks, limits and timeouts are unchanged: only the question
  is skipped.
- When the guard flags a command, `--purr asks first: <reason>` (or
  `--dangerously-purr asks first: <reason>`) is
  printed above the usual `confirm:` prompt. Only `y` or `yes` runs it; any
  other answer leaves it unexecuted, as without the flag.
- Keys typed while a turn runs are kept for the next message, except when the
  guard asks: then they are discarded, as for any approval prompt. Esc still
  cancels the turn and Ctrl-C still exits.
- The banner and `/tools` show the flag. The session log's `session_start`
  (and `resume`) settings carry `"approve"`: `"ask"`, `"guarded"` (`--purr`)
  or `"all"` (`--dangerously-purr`). Every `approval` line has `"by"`:
  `"user"`, `"--purr"`, `"--dangerously-purr"` or
  [`"own files"`](#mr-pips-own-notes-and-config).

**`--purr` is a guardrail, not a sandbox and not a promise of safety.** The
guard is a short denylist. It cannot see what a script, a build tool
(`make`, `npm run`), or an interpreter (`python -c`, `perl -e`) does, and it
does not catch every destructive program or an obfuscated command. File edits
and network access are not checked. Any file or page the model reads can
steer it (prompt injection).

**`--dangerously-purr` checks almost nothing.** `bash` is not sandboxed, so the model
can run any command, reach outside the workspace, change or delete any file
you can, and reach the network. Use it only where a mistake is cheap to undo:
a container or a throwaway VM.

### What still asks under `--dangerously-purr` (#113)

A floor of commands that ask even under `--dangerously-purr`, with the reason, as
`--purr` does. The same parser as the `--purr` guard finds them, so it sees
through `sudo`, `env`, `bash -c`, `eval` and compound commands, but the list is
much shorter:

| Command | Example |
|---|---|
| a recursive `rm` of `/`, everything in it, `~`, `$HOME` or `/home/<user>`, or any `rm --no-preserve-root` | `rm -rf /`, `rm -rf ~/`, `sudo rm -rf /*` |
| `mkfs` in any form | `mkfs.ext4 /dev/sdb1` |
| writing onto a device: `dd of=/dev/…` or a redirect to one (not `/dev/null` and the other pseudo-files) | `dd if=x.iso of=/dev/sdb`, `cat x > /dev/sdb` |
| a force push to `main` or `master` (or `--mirror`) | `git push -f origin main`, `git push origin +master` |

Anything else runs unasked, including commands the guard can't analyse. A force
push that names no branch isn't caught, since the floor doesn't look up which
branch you're on. This is a last line of defence against the worst mistakes,
not a guard: `rm -rf ~/project` runs unasked.

### Mr. Pip's own notes and config

These never ask, with or without a flag:

- a [`remember`](tools.md#memory-remember-and-memory-60) note, which always
  shows in full;
- reading or editing his user notes, `~/.agents/AGENTS.md`;
- reading or editing `~/.mrpip/config` or the repo's `.mrpip/config`. Your key
  is hidden from the model and can't be written back (#151). An edit that
  changes `api`, `base_url`, `api_key` or `api_key_env` still asks, since it
  could send your key somewhere else.

Each shows as `auto-approved (own files):`, and its `approval` line has
`"by": "own files"`. Editing the repo's `AGENTS.md` is an ordinary edit. The
rule is `own_files` in `src/workspace.rs`.

### Home files that may hold credentials (#150)

Under `--purr`, reading, listing or editing one of these in your home
directory asks first, with the reason `~/… may hold credentials`: `~/.ssh`,
`~/.gnupg`, `~/.aws`, `~/.azure`, `~/.kube`, `~/.docker/config.json`,
`~/.config/gh`, `~/.config/gcloud`, `~/.netrc`, `~/.git-credentials`,
`~/.password-store` and `~/.local/share/keyrings`. Not `~/.mrpip/config`:
its key is already hidden from the model and can't be written back (#151).
A `code_search` asks too when its path holds one (`code_search ~/.config`).
The list is `CREDENTIALS` in `src/workspace.rs`. `--dangerously-purr` doesn't
ask. Like the guard, it is a short list, not a sandbox: `bash` can still `cat`
any of them.

### A call made three times in a row (#141)

When Mr. Pip, or a crew member, makes the same tool call (same name, same
arguments) three times in a row within one turn or crew run, the third call
waits for you: `repeat (3 times in a row):` followed by the call. This is a loop
guard, not a permission, so it asks under `--purr` and `--dangerously-purr` too.
`y` runs it, and the call after that asks again if it is still the same. Anything
else answers the model with `rejected`: it repeated itself, so it should change
approach or say what is blocking it. The turn goes on. A crew member's prompt
names the run (`socks#1`). The answer is logged as an `approval` line like any
other.

### What the `--purr` guard asks about

The rules live in `src/guard.rs` (`ALWAYS` and `rule`). A command is asked
about when any command inside it matches:

- **Deletion:** `rm` with a recursive flag (`-r`, `-R`, `-rf`, `-fr`, split
  flags, `--recursive` and its abbreviations, `--no-preserve-root`), with or
  without `-f`; `find … -delete`; `shred`. Plain `rm file` and `rm -f file`
  run unasked.
- **Disks and devices:** `mkfs*`, `mkswap`, `wipefs`, `blkdiscard`, `fdisk`,
  `sfdisk`, `cfdisk`, `gdisk`, `sgdisk`, `parted`; `dd` with `of=` a `/dev`
  device or a computed target; output redirected to a `/dev` path other than
  the pseudo-files (`/dev/null`, `/dev/stdout`, `/dev/stderr`, `/dev/tty`,
  `/dev/fd/…`, …).
- **Git:** `git reset --hard`; `git clean` with `-f`/`--force` (not with
  `-n`); `git push` with `-f`, `--force…`, `--mirror` or a `+refspec`.
- **Permissions:** recursive `chmod`, `chown` or `chgrp` naming `/`, `~`,
  `$HOME`, `/home/<user>`, or a path under a system directory (`/etc`,
  `/usr`, `/var`, …).
- **Power:** `shutdown`, `reboot`, `halt`, `poweroff`, `init 0`/`6`,
  `systemctl poweroff|reboot|halt|kexec|suspend|hibernate`.
- **Fork bombs:** a shell function that pipes into itself (`:(){ :|:& };:`).

How commands are found:

- The command text is split the way a shell would: quotes, escapes, comments
  and heredoc bodies are respected, so `echo 'rm -rf x'` is just text. Every
  command is checked: each side of `;`, `&&`, `||`, `|` and `&`, subshells and
  groups, `if`/`for`/`while`/`case` bodies, and `$(…)`, backtick and `<(…)`
  substitutions, including inside double quotes.
- The program is matched by its base name, so `/bin/rm` and `\rm` are `rm`.
- Wrappers are looked through: `sudo`, `doas`, `env`, `command`, `exec`,
  `builtin`, `nohup`, `time`, `nice`, `ionice`, `timeout`, `stdbuf`,
  `setsid`, `watch`, `busybox`, `xargs`, and `find -exec`.
- Nested shells are analysed: the script given to `sh`/`bash`/`dash`/`zsh`/
  `ksh`/`fish` `-c`, and the text given to `eval`.

It also asks when it cannot analyse the command with confidence:

- an unfinished quote or substitution, or very deep nesting;
- a program name that is computed (`$CMD …`, `$(which rm) …`) or contains a
  glob, also behind a wrapper (`sudo $CMD`);
- `bash -c`/`eval` given computed text;
- a shell that reads its commands from input (`curl … | sh`, `bash <<EOF`);
- an unquoted heredoc whose body runs a command substitution.

A script file (`bash build.sh`, `./run.sh`) runs unasked: its contents are not
read.

## Safety at this milestone

Tools are on by default (`--no-tools` turns them off). File reads, listings and searches in the workspace run without confirmation; elsewhere in your home directory they ask first ([above](#home-files-that-may-hold-credentials-150)), and anything outside it is refused. searches precheck paths but have a [concurrent symlink-swap caveat](tools.md#code_search-18).
By default every `bash` command, `edit_file` change, `web_fetch` and `remember` note needs your explicit `y`, except [Mr. Pip's own notes and config](#mr-pips-own-notes-and-config).
`--purr` and `--dangerously-purr` answer those for one run
([above](#--purr-and---dangerously-purr-68-69)); see the [tool reference](tools.md)
for each tool's behavior and safety boundary. `bash` is **not
sandboxed** beyond its working directory.
