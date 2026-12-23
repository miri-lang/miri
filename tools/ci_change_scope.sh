#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright (c) Viacheslav Shynkarenko
#
# Decide whether a CI run needs the Rust build and the tests. It does, unless
# every file the change touches is documentation that no build, test binary
# or test gate reads.
#
# Usage: tools/ci_change_scope.sh <base commit>
#
# Prints the changed files and the decision, and appends
# MIRI_CODE_CHANGED=true|false to $GITHUB_ENV. Whatever it cannot read (no
# base, a base it cannot fetch, an empty diff) counts as a code change, so a
# failure here runs more, never less.

set -uo pipefail

# Kept to the files no test reads. A Markdown file under docs/, skills/,
# evals/, src/ or .claude/skills/ is not documentation-only: tests compile
# its code blocks or compare it with generated output. The principle audit
# reads these files too, and it runs on every change.
DOCS_ONLY='^([^/]+\.md|LICENSE|banner\.png|media/.+|\.github/PULL_REQUEST_TEMPLATE\.md)$'

base="${1:-}"
code=true

if [[ -n "$base" && ! "$base" =~ ^0+$ ]]; then
  git cat-file -e "${base}^{commit}" 2>/dev/null \
    || git fetch --quiet --depth=1 origin "$base" 2>/dev/null
  # --no-renames lists both sides of a rename, so moving code into a
  # documentation path still counts as touching code.
  if files="$(git diff --name-only --no-renames "$base" HEAD 2>/dev/null)" && [[ -n "$files" ]]; then
    echo "Files the change touches:"
    sed 's/^/  /' <<<"$files"
    if ! grep -qvE "$DOCS_ONLY" <<<"$files"; then
      code=false
    fi
  else
    echo "Cannot diff against '$base': treating the change as code."
  fi
else
  echo "No base commit: treating the change as code."
fi

if [[ "$code" == true ]]; then
  echo "The change touches code: the build and the tests run."
else
  echo "Documentation only: the Rust build and the tests are skipped."
fi
echo "MIRI_CODE_CHANGED=$code" >> "${GITHUB_ENV:-/dev/null}"
