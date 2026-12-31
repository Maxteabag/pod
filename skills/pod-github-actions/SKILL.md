---
name: pod-github-actions
description: Publish and track a GitHub Actions workflow run.
---
# GitHub Actions
Publish one `workflow_run` artifact for a run and update that same artifact until the run finishes; never create one artifact per poll. It needs `gh`, signed in to an account that can read the repository.

`gh` gives the whole payload. Every update needs it whole too:

```sh
payload() {
  gh run view RUN_ID -R OWNER/REPO --json databaseId,url,workflowName,conclusion,jobs -q '{provider: "github",
    run_id: (.databaseId | tostring), run_url: .url, workflow_name: .workflowName, conclusion: .conclusion,
    total_steps: ([.jobs[].steps[]] | length),
    completed_steps: ([.jobs[].steps[] | select(.status == "completed")] | length)}'
}
pod-agent-artifacts create "$CLAUDE_PWA_SESSION" workflow_run "CI on main" "Running" "$(payload)"
pod-agent-artifacts update ARTIFACT_ID active "$(payload)"      # while it runs
pod-agent-artifacts update ARTIFACT_ID completed "$(payload)"   # it succeeded; use failed when it did not
```

`create` prints the `artifact_id`. To follow a run past the end of your turn, start `gh run watch RUN_ID -R OWNER/REPO --exit-status` as a [background job](../pod-background-jobs/SKILL.md) that wakes your goal, and update the artifact when it ends.

Workflow-run artifacts show in the conversation, not in Updates: a CI result
is not something the user can act on there. When a failure actually blocks
your work, diagnose it first, then ask one `pod-decisions` question naming
what is blocked and the options (retry, fix, skip). Withdraw it if you fix the
failure yourself.

When a merge must wait for CI, verify final check results explicitly before
merging. `gh pr merge --auto` can merge immediately when the repository has no
required checks; it is not a substitute for waiting on the workflow. Read back
the PR's state and merge SHA, and distinguish local test results from CI results.
