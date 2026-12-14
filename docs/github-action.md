# Code review and GitHub

## `lair review`

`lair review` has the agent review a change. It reads the diff, then reads the changed files and their callers to
confirm each finding, and prints the findings most severe first:

```console
$ lair review
CRITICAL src/store/mod.rs:212  SQL injection
         the conversation id is formatted into the query; a crafted id runs its own SQL
MEDIUM   src/turn.rs:88  error swallowed
         a failed save is logged and the turn reports success
```

| Command | Reviews |
| --- | --- |
| `lair review` | Your branch since it left the default branch (`origin/HEAD`, else `main` or `master`), including uncommitted changes to tracked files |
| `lair review main` | What your branch changed since it left `main`, or any branch, tag or commit you name. Commits that landed there later don't count |
| `lair review --pr 42` | Pull request 42, using the GitHub CLI (`gh`) to fetch its diff |
| `lair review --json` | Any of the above, as JSON: `{"reviewed", "truncated", "findings": [{"severity", "file", "line", "title", "detail"}], "answer"}` |

To review with another model, put its name after the base or the PR number: `lair review main qwen3`, or
`lair review --pr 42 claude-sonnet-5-5@anthropic`. With no name, lair uses the first local chat model, the
same as `lair chat`.

The review only reads. Every tool that would change a file, run a command or go online is denied, so the model
works with `read_file`, `search_files`, `search_code` and `diagnostics`. One caveat: a PreToolUse hook that
approves a tool runs that tool here too. Severities are `critical`, `high`, `medium` and `low`. The tool steps go
to stderr, so `lair review --json > review.json` captures only the JSON.

The model gets the list of changed files and up to 60,000 characters of the diff, lock files last. It is told to
open the files that don't fit, but may miss some. lair then prints a warning to stderr, and the JSON has
`"truncated": true`. For a change that big, review it in parts.

You can run it from any folder of the repository: paths are read from its top.

With `--pr`, the diff comes from GitHub but the surrounding code is read from your checkout. Check out the PR
(`gh pr checkout 42`) for the most accurate review.

## The GitHub Action

[`.github/actions/lair`](../.github/actions/lair/action.yml) brings lair into your repository's workflows:

- **On a pull request** it runs `lair review --pr` and posts the findings as a review comment.
- **On a `/lair <task>` comment**, on an issue or a pull request, it runs `lair chat -p "<task>"`. If the task
  changed files, it pushes them to a new branch, opens a pull request and links it in a reply. On a pull request,
  the new branch starts from the PR's branch and the new PR targets it. If nothing changed, it replies with
  lair's answer. If lair's own checks still fail or it stopped early, it says so, opens the PR as a draft (where
  your plan has drafts) and fails the job.

Only comment authors the repository trusts can start a task: owners, members and collaborators by default
(`allowed-associations`). A task runs an agent with every tool allowed, as `lair chat -p` does. Commands run in
lair's sandbox, but the job's token and secrets are on the runner. That's also why a task never runs on a pull
request from a fork (see [Forks](#things-to-know)).

### The model: runners have no GPU

GitHub-hosted runners are small CPU machines without a GPU. A local model there is slow and has to be
downloaded on every run. Pick one of these:

| Option | How | Trade-off |
| --- | --- | --- |
| **A small CPU model** | `pull: Qwen/Qwen3-4B-GGUF:Q4_K_M`. Cache `${{ runner.temp }}/lair/models` with `actions/cache` | Free, and nothing leaves GitHub. A 4B model on 4 vCPUs takes minutes per review and finds less than a big model. |
| **A self-hosted GPU runner** | `runs-on: [self-hosted, gpu]` on a machine with lair's CUDA or Vulkan build. `install.sh` picks it | Fast and private. You run the machine. |
| **A lair node you control** | On a self-hosted runner in your tailnet, `model: qwen3-32b@workstation` runs on that machine through `lair serve` | Uses the GPU you already have. The runner has to reach the node. |
| **A cloud provider** | `provider: anthropic` with `ANTHROPIC_API_KEY` in the job's `env`, and `model: claude-sonnet-5-5@anthropic` ([providers](providers.md)) | Fast, no hardware. The diff and the code the agent reads go to the provider, billed to your key. |

Nothing is downloaded unless you ask: the action sets `LAIR_DEFAULT_MODEL=""`, so with no `pull`, `provider` or
remote `model`, lair stops with "no chat model found".

### Sample workflow

Save this as `.github/workflows/lair.yml` in your repository:

```yaml
name: lair
on:
  pull_request:
  issue_comment:
    types: [created]

permissions:
  contents: write        # push the task's branch
  pull-requests: write   # post reviews, open PRs
  issues: write          # reply to comments

jobs:
  lair:
    # Reviews on PRs; tasks only for comments that start with /lair.
    if: github.event_name == 'pull_request' || startsWith(github.event.comment.body, '/lair')
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - uses: bernardofernandezz/lair/.github/actions/lair@main
        env:
          ANTHROPIC_API_KEY: ${{ secrets.ANTHROPIC_API_KEY }}
        with:
          provider: anthropic
          model: claude-sonnet-5-5@anthropic
```

For a CPU model instead, drop `env`, `provider` and `model`, and add `pull: Qwen/Qwen3-4B-GGUF:Q4_K_M` plus an
`actions/cache` step for `${{ runner.temp }}/lair/models`.

Inputs:

| Input | Default | What it does |
| --- | --- | --- |
| `mode` | `auto` | `review`, `task`, or `auto`: review on `pull_request`, task on `issue_comment` / `pull_request_review_comment` |
| `model` | first local chat model | The model, as `lair chat` takes it: part of a name, `auto`, `model@node` or `model@provider` |
| `pull` | none | A model to download first with `lair pull` |
| `provider` | none | `anthropic`, `openai` or `gemini`. The key comes from the job's `env`. `openai` and `gemini` also need `model: <name>@<provider>`, e.g. `gpt-5@openai` |
| `allowed-associations` | `OWNER,MEMBER,COLLABORATOR` | Who can start a `/lair` task |
| `github-token` | `github.token` | The token `gh` uses |

The `pr-url` output is the pull request a task opened.

### Things to know

- **Forks: reviews.** On the `pull_request` event of a pull request from a fork, GitHub gives the workflow a
  read-only token and no secrets. The review can't post its comment, and a cloud provider has no key. Don't switch
  to `pull_request_target` to get around this: that runs with your secrets on a stranger's diff. A PR's author can
  also write instructions aimed at the reviewer into the diff. The review only reads, but treat its comment as
  advice.
- **Forks: tasks.** A comment is different: `issue_comment` runs with your secrets and a write token even when the
  pull request comes from a fork, and a task runs that branch's code (its tests, its `AGENTS.md`). So the action
  refuses `/lair` on pull requests from forks, whoever asks, and replies why. To use it there, review the code
  first, then push the branch to your repository and open a pull request from it.
- **Let Actions open pull requests.** GitHub blocks it by default, whatever the workflow's `permissions` say: turn
  on **Settings → Actions → General → Allow GitHub Actions to create and approve pull requests**. Without it, the
  task's branch is pushed and the reply names it, but no PR is opened.
- **PRs opened by the action don't trigger workflows.** GitHub doesn't start workflows for events made with
  `github.token`. To run CI on lair's PRs, pass a personal access token or a GitHub App token as `github-token`.
- **Every run starts fresh.** lair's data lives in `$RUNNER_TEMP/lair` and disappears with the job. Only the
  models folder is worth caching.
