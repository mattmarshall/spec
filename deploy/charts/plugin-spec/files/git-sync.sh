# git-sync: keep one shallow clone per repository under ROOT, forever.
#
#   git-sync.sh ROOT DEPTH PERIOD [NAME URL TOKEN_FILE]...
#
# TOKEN_FILE may be empty for a repository that needs no credential.
#
# ⛔ THE TOKEN IS READ FROM ITS FILE EACH TIME GIT ASKS FOR IT, NEVER KEPT.
# The default token is a GitHub App installation token. It expires after an hour,
# and a CronJob replaces it in the Secret. This loop used to take it from an
# environment variable, which is fixed when the container starts, and clone with it
# inside the URL, which git then saves in .git/config as `origin`. So every private
# clone stopped updating an hour after the pod started, and the discarded error
# output hid it: on 2026-12-26 the live pod's private clones dated from 2026-12-22.
# Public repositories kept working, because GitHub never asks for a credential.
#
# Tested by //tools/git_sync:git_sync_test.
set -u

root=$1 depth=$2 period=$3
shift 3

# Fail rather than wait for a password nobody will type.
export GIT_TERMINAL_PROMPT=0

# git URL TOKEN_FILE ARGS...: run git with a credential for URL's host only. The
# token reaches git through a helper, so it is in no argument list and on no disk.
with_credential() {
  scheme=${1%%://*}
  host=${1#*://}
  host=${host%%/*}
  GIT_SYNC_TOKEN_FILE=$2
  export GIT_SYNC_TOKEN_FILE
  shift 2
  if [ -n "$GIT_SYNC_TOKEN_FILE" ]; then
    git -c credential.helper= \
      -c "credential.$scheme://$host.helper=!f() { if [ \"\$1\" = get ]; then echo username=oauth2; echo \"password=\$(cat \"\$GIT_SYNC_TOKEN_FILE\")\"; fi; }; f" \
      "$@"
  else
    git -c credential.helper= "$@"
  fi
}

sync_one() {
  dir=$root/$1
  if [ -d "$dir/.git" ]; then
    # By URL, not `origin`: nothing saved in the clone decides what is fetched.
    with_credential "$2" "$3" -C "$dir" fetch --quiet --depth "$depth" "$2" HEAD \
      && git -C "$dir" reset --quiet --hard FETCH_HEAD
  else
    with_credential "$2" "$3" clone --quiet --depth "$depth" "$2" "$dir"
  fi
}

sync_all() {
  while [ $# -ge 3 ]; do
    # One repository failing must not stop the others, but it must be in the log.
    sync_one "$1" "$2" "$3" || echo "git-sync: $1 did not update from $2" >&2
    shift 3
  done
}

while true; do
  sync_all "$@"
  sleep "$period"
done
