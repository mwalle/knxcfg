#!/usr/bin/env python3
"""Import a legacy git repository that tracks an ETS project file into a
knxcfg project repository, one commit per change of the ETS file.

The legacy repository holds a .knxproj or .knxprojarchive file (in git LFS or
not), for example the KNX/Archive folder of ETS kept in git. Its first-parent
history is replayed: every commit that changes the project file becomes one
commit in the new repository, made by `knxcfg import --force`, with the
original author, author date and message, plus a `Legacy-commit:` trailer.
Commits that do not change the file (ArchiveHistory.txt, Haus.checkout, ...)
are skipped.

Run it again on the same destination to append the legacy commits made since
the last run.

Product data is taken from the ETS file into the new project's vendor/, never
from the global store, so the new repository stands on its own
(--global-store to allow it).

    tools/import-legacy.py ~/.wine/.../KNX/Archive ~/knx/haus
"""

import argparse
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

SUFFIXES = (".knxproj", ".knxprojarchive")
TRAILER = "Legacy-commit"
LFS_POINTER = b"version https://git-lfs.github.com/spec/"


def git(repo, *args, input=None, env=None, check=True):
    r = subprocess.run(
        ["git", "-C", str(repo), *args],
        input=input,
        stdout=subprocess.PIPE,
        env=env,
        check=check,
    )
    return r.stdout


def git_text(repo, *args):
    return git(repo, *args).decode().strip()


def project_file(src, commit, wanted):
    """The ETS project file in a commit's tree, or None."""
    names = git(src, "ls-tree", "-r", "-z", "--name-only", commit).decode().split("\0")
    if wanted:
        return wanted if wanted in names else None
    found = [n for n in names if n.endswith(SUFFIXES)]
    if len(found) > 1:
        sys.exit(f"{commit[:12]} has several project files ({', '.join(found)}); pick one with --file")
    return found[0] if found else None


def blob_content(src, commit, path):
    data = git(src, "cat-file", "blob", f"{commit}:{path}")
    if data.startswith(LFS_POINTER):
        # Uses the local LFS objects, fetches from the remote if one is missing.
        data = git(src, "lfs", "smudge", "--", path, input=data)
    return data


def default_knxcfg():
    found = shutil.which("knxcfg")
    if found:
        return found
    built = Path(__file__).resolve().parent.parent / "target" / "release" / "knxcfg"
    if built.exists():
        return str(built)
    sys.exit("knxcfg not found in PATH or target/release; give it with --knxcfg")


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("src", type=Path, help="legacy git repository")
    ap.add_argument("dest", type=Path, help="knxcfg project repository (created if missing or empty)")
    ap.add_argument("--rev", default="HEAD", help="legacy revision to import up to (default HEAD)")
    ap.add_argument("--file", help="path of the ETS file in the legacy repository (default: the only "
                    "*.knxproj or *.knxprojarchive in each commit)")
    ap.add_argument("--knxcfg", default=None, help="knxcfg binary (default: from PATH, else target/release)")
    ap.add_argument("--global-store", action="store_true",
                    help="let the import use knxprod files of the global store instead of vendoring them")
    ap.add_argument("-v", "--verbose", action="store_true", help="show knxcfg's output")
    args = ap.parse_args()

    knxcfg = args.knxcfg or default_knxcfg()
    src, dest = args.src.resolve(), args.dest.resolve()
    git(src, "rev-parse", "--git-dir")

    # Where to continue: after the last legacy commit already imported.
    done = None
    if dest.exists() and any(dest.iterdir()):
        if not (dest / ".git").exists():
            sys.exit(f"{dest} is not empty and not a git repository")
        done = git(dest, "log", "-1", "--format=%(trailers:key=" + TRAILER + ",valueonly)",
                   "--grep", f"^{TRAILER}: ", check=False).decode().strip() or None
        if not done:
            sys.exit(f"{dest} holds no commit with a {TRAILER} trailer; not continuing into it")
        if git(dest, "status", "--porcelain", "--untracked-files=normal"):
            sys.exit(f"{dest} has uncommitted changes")
    else:
        subprocess.run([knxcfg, "init", str(dest)], check=True, stdout=subprocess.DEVNULL)
        git(dest, "init", "-q")
        git(dest, "config", "diff.knxprod.textconv", f"{knxcfg} knxprod-text")

    commits = git_text(src, "rev-list", "--reverse", "--first-parent", args.rev).split()
    prev_blob = None
    if done:
        if done not in commits:
            sys.exit(f"{dest}'s last legacy commit {done[:12]} is not in the first-parent history of {args.rev}")
        idx = commits.index(done)
        path = project_file(src, done, args.file)
        prev_blob = path and git_text(src, "rev-parse", f"{done}:{path}")
        commits = commits[idx + 1:]

    env = dict(os.environ)
    tmp = Path(tempfile.mkdtemp(prefix="knxcfg-legacy-"))
    if not args.global_store:
        env["XDG_DATA_HOME"] = str(tmp / "no-global-store")

    imported = 0
    try:
        for commit in commits:
            path = project_file(src, commit, args.file)
            if not path:
                continue
            blob = git_text(src, "rev-parse", f"{commit}:{path}")
            if blob == prev_blob:
                continue
            prev_blob = blob

            subject = git_text(src, "log", "-1", "--format=%s", commit)
            print(f"{commit[:12]} {subject}")
            # Keep the file's name: knxcfg names the unpacked knxprods after it.
            ets_file = tmp / Path(path).name
            ets_file.write_bytes(blob_content(src, commit, path))
            r = subprocess.run([knxcfg, "-C", str(dest), "import", "--force", str(ets_file)],
                               env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
            if args.verbose or r.returncode:
                print(r.stdout, end="")
            if r.returncode:
                git(dest, "reset", "-q", "--hard")
                git(dest, "clean", "-q", "-fd")
                sys.exit(f"knxcfg import of {commit[:12]}:{path} failed; {dest} is back at its last commit")
            for line in r.stdout.splitlines():
                if line.startswith("Imported "):
                    print("    " + line)

            git(dest, "add", "-A")
            if not git(dest, "diff", "--cached", "--name-only"):
                # ETS changed only what knxcfg does not keep; the empty commit
                # still records how far the import got.
                print("    no change in the knxcfg project")
            name, email, date, body = git(src, "log", "-1", "--format=%an%x00%ae%x00%aI%x00%B", commit).decode().split("\0", 3)
            message = f"{body.rstrip()}\n\n{TRAILER}: {commit}\n"
            cenv = dict(env, GIT_AUTHOR_NAME=name, GIT_AUTHOR_EMAIL=email, GIT_AUTHOR_DATE=date)
            git(dest, "commit", "-q", "--allow-empty", "--cleanup=whitespace", "-F", "-",
                input=message.encode(), env=cenv)
            imported += 1
    finally:
        shutil.rmtree(tmp, ignore_errors=True)

    print(f"{imported} legacy commit(s) imported into {dest}" if imported else "nothing new to import")


if __name__ == "__main__":
    main()
