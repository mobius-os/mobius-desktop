#!/bin/bash
# Checks that a GitHub environment protects the signing keys in it, and says who
# can approve their use. Run it before saving a key there: in an environment
# without these rules, anyone who can push a branch could read the key.
#
#   bash scripts/release/check-environment.sh <environment>
set -euo pipefail

ENVIRONMENT=$1
fail() {
  echo "check-environment: $1 (Settings → Environments → $ENVIRONMENT)" >&2
  exit 1
}

cd "$(dirname "$0")"
REPO=$(gh repo view --json nameWithOwner --jq .nameWithOwner)
gh api "repos/$REPO/environments/$ENVIRONMENT" > /dev/null || fail "$REPO has no such environment, or you may not see it"
rule() { gh api "repos/$REPO/environments/$ENVIRONMENT$1" --jq "$2"; }

APPROVERS=$(rule "" '.protection_rules[] | select(.type == "required_reviewers") | .reviewers[].reviewer | .login // .slug')
[ -n "$APPROVERS" ] || fail "nobody has to approve its use"
[ "$(rule "" .can_admins_bypass)" = false ] || fail "administrators can skip the approval"
[ "$(rule "" .deployment_branch_policy.custom_branch_policies)" = true ] || fail "it isn't limited to main"
[ "$(rule /deployment-branch-policies '[.branch_policies[] | .type + " " + .name] | join(",")')" = "branch main" ] ||
  fail "it isn't limited to main"
echo "Keys in $ENVIRONMENT of $REPO are used only on main, after an approval by:"
echo "$APPROVERS" | sed 's/^/  /'
