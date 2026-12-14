#!/bin/sh
# Run the eval set once per harness, unattended, and send the week's records out as a pull request, with an issue
# when they regressed. octoflow-evals.timer starts it every Sunday; docs/design.md (Evals) has the units and what a
# run costs.
#
#   evals/weekly.sh [--dry-run] [<cargo xtask eval flag>...]
#
# It works in a worktree of its own, ~/GitHub/octoflow-ai-evals, made from the repository this script is in and put on
# a detached origin/main after a fetch, so each run's evals and records start from what main holds, and leaves the
# checkout it was started from alone; the script itself is that checkout's copy. In it:
#
# 1. It refuses to start unless `herdr status server` reports a running server, the one HERDR_SOCKET_PATH, else
#    HERDR_SESSION, else herdr's default session picks: every trial runs its agents in herdr panes. It refuses too
#    when the records of today already went out, origin having branch evals-<date> or main a <date>-<kind>.jsonl of
#    HARNESSES: a second run would append to those files or be refused the push.
# 2. It runs `cargo xtask eval --repeat 3 --config <kind> -- --agent <kind> --permission-mode bypassPermissions` for
#    each kind of HARNESSES in turn, so <date>-<kind>.jsonl holds that harness's records. bypassPermissions is the
#    mode under which no harness stops to ask, which nobody would answer. Flags given after --dry-run go on to each
#    eval after --repeat 3, such as `--tasks docs --repeat 1`; `--` and `--config`, which would take every config's
#    harness or file from it, are refused. A config whose eval exits non-zero, or that does not
#    start because herdr stopped answering, is noted, and the rest still run.
# 3. It runs `cargo xtask eval-compare`, whose Markdown report is the pull request's body.
# 4. It commits the new records on the detached HEAD, pushes that to origin as branch evals-<date>, so no local branch
#    piles up, and opens its pull request against main. When eval-compare found a regression in a config of HARNESSES
#    that ran in full, it opens an issue `Eval regression <date>: <configs>` labelled needs-triage with the pull
#    request's body; a config cut short, whose file is partial, or one this run does not measure (another config's
#    files on main) is in the report but names no issue.
#
# --dry-run stops before the push: it prints the pull request and issue it would open and leaves the commit as the
# worktree's HEAD, which the next run replaces.
#
# A run stopped by SIGTERM, SIGINT or SIGHUP (systemd stopping the unit on a shutdown, say) still commits, pushes and
# opens the pull request for the records written so far, as does one where configs failed; the body names each config
# that did not run in full and why, so a later run compares against what this one measured.
#
# Exits 0 when every config ran and its records went out, regression or not; 1 when it refused to start, a config did
# not run in full, no config wrote a record (nothing goes out then) or a step it needs failed; 2 for a usage error; 128
# plus the signal's number when stopped by one, after sending out what there was. Needs git, herdr, cargo and gh, with gh logged in to
# the repository origin names.
set -eu

# The harness kinds measured, in the order their evals run; each is a value of run's --agent.
HARNESSES="claude codex agy opencode pi"
# The worktree the evals run in, made on the first run and reused, reset to origin/main, by each one after.
WORKTREE="$HOME/GitHub/octoflow-ai-evals"
NL='
'

usage() {
    echo "usage: evals/weekly.sh [--dry-run] [<cargo xtask eval flag>...]"
}

# Exits 0 when the herdr server this environment picks is running. `herdr status server` exits 0 either way and says
# which on its `status:` line.
herdr_running() {
    herdr status server 2>/dev/null | grep -qx 'status: running'
}

# Puts WORKTREE on a detached, freshly fetched origin/main of the repository this script is in, making the worktree
# when it does not exist, also when it was deleted without `git worktree remove`, and removes what an earlier run left
# in evals/results/ that main does not track.
reset_worktree() {
    repo=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
    git -C "$repo" fetch --quiet origin
    if [ -e "$WORKTREE" ]; then
        git -C "$WORKTREE" checkout --quiet --force --detach origin/main
        git -C "$WORKTREE" clean --quiet -fd -- evals/results
    else
        git -C "$repo" worktree prune
        git -C "$repo" worktree add --quiet --detach "$WORKTREE" origin/main
    fi
}

# Exits 0 when the records of date already went out: origin has branch, or main, which WORKTREE must be on, has
# date's file of a kind of HARNESSES.
already_sent() {
    git rev-parse --verify --quiet "refs/remotes/origin/$branch" >/dev/null && return 0
    for kind in $HARNESSES; do
        [ ! -e "evals/results/$date-$kind.jsonl" ] || return 0
    done
    return 1
}

# Appends to not_run, the Markdown list of configs that did not run in full, kind with the reason why, and kind to
# partial.
note_not_run() {
    not_run="$not_run- \`$1\`: $2$NL"
    partial="$partial$1 "
}

# Prints, comma-separated in HARNESSES' order, the configs that report, eval-compare's, names on its `Regression in:`
# line and that ran in full here: kinds of HARNESSES not in partial. Prints nothing when there are none.
issue_configs() {
    regressed=$(sed -n 's/^Regression in: \(.*\)\.$/\1/p' "$1")
    configs=""
    for kind in $HARNESSES; do
        case ", $regressed, " in *", $kind, "*) ;; *) continue ;; esac
        case $partial in *" $kind "*) continue ;; esac
        configs="${configs:+$configs, }$kind"
    done
    printf '%s' "$configs"
}

# Runs each config's eval from WORKTREE, which must be the current directory, giving each the flags it was called
# with. Adds each kind to finished once its eval returned, and to not_run when it failed or could not start.
run_configs() {
    for kind in $HARNESSES; do
        if ! herdr_running; then
            note_not_run "$kind" "not started: herdr was no longer running"
        elif cargo xtask eval --repeat 3 --config "$kind" "$@" -- --agent "$kind" --permission-mode bypassPermissions
        then
            :
        else
            note_not_run "$kind" "its eval exited $?; the records it wrote are included"
        fi
        finished="$finished $kind "
    done
}

# Stages evals/results/ and exits 0 when that staged a record; says so on stderr and exits 1 when there was none.
staged_records() {
    git add -- evals/results || return 1
    if git diff --cached --quiet; then
        echo "weekly.sh: no config wrote a record; nothing to send" >&2
        return 1
    fi
}

# Commits the staged records on branch, writes the pull request's body, and pushes and opens the pull request and, on
# a regression, the issue; under dry_run prints both instead. Exits on a failure: never call it as a condition, where
# the shell would ignore one.
publish() {
    publishing=true

    # The comparison runs on the records as they are now, committed or not; its exit says whether they regressed.
    compare_status=0
    cargo xtask eval-compare >"$tmp/report.md" || compare_status=$?
    case $compare_status in
        0 | 1) ;;
        *) printf '%s\n' "# Eval comparison" "" \
            "\`cargo xtask eval-compare\` could not compare (exit $compare_status);" \
            "\`journalctl --user -u octoflow-evals\` says why." >"$tmp/report.md" ;;
    esac
    cp "$tmp/report.md" "$tmp/body.md"
    if [ -n "$not_run" ]; then
        printf '\n## Configs that did not run in full\n\n%s' "$not_run" >>"$tmp/body.md"
    fi

    git commit --quiet -m "Eval results of $date, from evals/weekly.sh"
    pr_title="Eval results $date"
    issue_title=""
    if [ "$compare_status" = 1 ]; then
        configs=$(issue_configs "$tmp/report.md")
        [ -z "$configs" ] || issue_title="Eval regression $date: $configs"
    fi

    if $dry_run; then
        echo "Dry run: the commit stays in $WORKTREE as its HEAD, unpushed."
        printf '\nPull request against main: %s\n\n' "$pr_title"
        cat "$tmp/body.md"
        if [ -n "$issue_title" ]; then
            printf '\nIssue, labelled needs-triage: %s\n\n' "$issue_title"
            cat "$tmp/body.md"
        fi
        return 0
    fi
    git push --quiet origin "HEAD:refs/heads/$branch"
    pr_url=$(gh pr create --base main --head "$branch" --title "$pr_title" --body-file "$tmp/body.md")
    echo "$pr_url"
    if [ -n "$issue_title" ]; then
        printf '\nThe records: %s\n' "$pr_url" >>"$tmp/body.md"
        gh issue create --title "$issue_title" --label needs-triage --body-file "$tmp/body.md"
    fi
}

# What a signal does: notes each config whose eval had not returned, sends out what was written unless that was
# already under way, and exits with the signal's status.
stopped() {
    trap - TERM INT HUP
    if ! $publishing; then
        for kind in $HARNESSES; do
            case $finished in
                *" $kind "*) ;;
                *) note_not_run "$kind" "the weekly run was stopped by SIG$1 before its eval finished" ;;
            esac
        done
        if staged_records; then
            publish
        fi
    fi
    exit "$2"
}

main() {
    dry_run=false
    case ${1:-} in
        --dry-run) dry_run=true; shift ;;
        -h | --help) usage; exit 0 ;;
    esac
    for flag in "$@"; do
        case $flag in
            -- | --config | --config=*)
                echo "weekly.sh: $flag is the script's own, set per config; it cannot be given" >&2
                usage >&2
                exit 2 ;;
        esac
    done

    if ! herdr_running; then
        echo "weekly.sh: herdr is not running for this environment, and every trial needs it. Start it (herdr), or" \
            "point HERDR_SOCKET_PATH or HERDR_SESSION at a running server, then run this again." >&2
        exit 1
    fi
    reset_worktree
    cd "$WORKTREE"

    date=$(date +%F)
    branch="evals-$date"
    if already_sent; then
        echo "weekly.sh: the records of $date already went out (origin has $branch, or main their files); a second" \
            "run the same day would append to them. Run it again tomorrow." >&2
        exit 1
    fi
    tmp=$(mktemp -d)
    not_run=""
    partial=" "
    finished=" "
    publishing=false
    trap 'rm -rf "$tmp"' EXIT
    trap 'stopped TERM 143' TERM
    trap 'stopped INT 130' INT
    trap 'stopped HUP 129' HUP

    run_configs "$@"
    if ! staged_records; then
        exit 1
    fi
    publish
    [ -z "$not_run" ] || exit 1
}

# The whole body is in functions and called from this last line, so a change to this file while it runs, such as a
# pull in the checkout it was started from, cannot change what the running shell reads next.
main "$@"
