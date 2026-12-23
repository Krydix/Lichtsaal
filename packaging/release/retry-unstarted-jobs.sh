#!/usr/bin/env bash
# Re-run a workflow run whose jobs never got a runner from GitHub.
#   retry-unstarted-jobs.sh <run id>
# Needs gh, GH_TOKEN with actions:write and checks:read, and GITHUB_REPOSITORY.
# Runs with a real failure or a job somebody cancelled are left alone.
set -euo pipefail

run=$1
api="repos/$GITHUB_REPOSITORY"
max_attempts=6
poll=${POLL_SECONDS:-60}
backoff=${BACKOFF_SECONDS:-300}

while true; do
    # A failed request prints nothing. Ask again instead of giving up on the run.
    read -r status conclusion attempt < <(
        gh api "$api/actions/runs/$run" --jq '[.status, .conclusion // "none", .run_attempt] | join(" ")' || true
    ) || { sleep "$poll"; continue; }
    case $status in
        completed) ;;
        waiting)
            echo "Run $run got its runners and waits for an approval"
            exit 0
            ;;
        *)
            sleep "$poll"
            continue
            ;;
    esac
    if [[ $conclusion == success ]]; then
        echo "Run $run succeeded on attempt $attempt"
        exit 0
    fi

    jobs=$(gh api "$api/actions/runs/$run/jobs?per_page=100" \
        --jq '.jobs[] | select(.conclusion != "success" and .conclusion != "skipped") | "\(.id) \(.name)"')
    if [[ -z $jobs ]]; then
        echo "Run $run has no failed job to retry"
        exit 0
    fi
    while read -r id name; do
        messages=$(gh api "$api/check-runs/$id/annotations" --jq '.[].message')
        if [[ $messages != *"was not acquired by Runner"* ]]; then
            echo "Not retrying: $name did not stop for lack of a runner"
            exit 0
        fi
        echo "$name never got a runner on attempt $attempt"
    done <<< "$jobs"

    if ((attempt >= max_attempts)); then
        echo "::error::GitHub had no runner for run $run in $attempt attempts. Re-run its failed jobs later."
        exit 1
    fi
    sleep $((backoff * (attempt - 1)))
    gh api -X POST "$api/actions/runs/$run/rerun-failed-jobs" > /dev/null
    echo "Started attempt $((attempt + 1)) of $max_attempts"
    sleep "$poll"
done
