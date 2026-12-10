#!/usr/bin/env bash
set -euo pipefail

workflow="$(dirname "$0")/workflows/dependabot-automerge.yml"
grep -Fq 'github.event.workflow_run.head_repository.full_name == github.repository' "$workflow"
export REPO=example/project SHA=checked BRANCH=dependabot/cargo/example

case_run() (
  head_from_pr="$1"
  pr_is_fork="$2"
  gh() {
    case "$1 $2" in
      'pr list')
        printf '[{"number":17,"author":{"login":"app/dependabot"},"headRefOid":"%s","isCrossRepository":%s}]\n' "$head_from_pr" "$pr_is_fork" ;;
      'api repos/example/project/commits/checked/check-runs?per_page=100')
        printf '[{"status":"completed","conclusion":"success"}]\n' ;;
      'pr merge')
        [ "$*" = 'pr merge 17 --repo example/project --match-head-commit checked --squash' ] || return 1
        echo 'The merge was pinned to the checked commit.' ;;
      *) return 1 ;;
    esac
  }
  source <(sed -n '/        run: |/,$p' "$workflow" | sed '1d;s/^          //')
)

accepted=$(case_run checked false)
stale=$(case_run newer false)
fork=$(case_run checked true)
grep -Fq 'The merge was pinned to the checked commit.' <<<"$accepted"
grep -Fq 'No open Dependabot pull request matches the checked commit' <<<"$stale"
grep -Fq 'No open Dependabot pull request matches the checked commit' <<<"$fork"
if grep -Fq 'The merge was pinned' <<<"$stale$fork"; then exit 1; fi
echo 'The automated merge tests passed.'
