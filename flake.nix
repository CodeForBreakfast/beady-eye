{
  description = "Trees of work from beads trackers, with what each agent is doing on its bead";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    # bd is built from beads' overlay on this flake's nixpkgs, so beads' own
    # nixpkgs pin is never read.
    #
    # The checks and the container image run this bd. A bd on a schema other
    # than the tracker's cannot read it, and from 1.4 bd migrates a tracker
    # only when `bd migrate schema` tells it to. So a pin that moves the schema
    # ships in a release before any tracker moves. That release's notes say the
    # image needs a migrated tracker, and whoever runs the image deploys it as
    # they migrate theirs.
    beads.url = "github:gastownhall/beads/v1.4.2";
    beads.inputs.nixpkgs.follows = "nixpkgs";
    # The dependency build is its own derivation here, and crane is what makes
    # one. It declares no inputs of its own, so it costs a lock entry and
    # nothing else.
    crane.url = "github:ipetkov/crane";
  };

  outputs = { self, nixpkgs, flake-utils, beads, crane }:
    let
      cargoToml = builtins.fromTOML (builtins.readFile ./Cargo.toml);

      flakeDescription = (import ./flake.nix).description;

      # Every check is built from a source tree, and nix hashes the whole of
      # the one it is handed. So a file in there that no check reads still
      # gives every check a derivation nothing has built before, and the run
      # rebuilds all of them for a verdict the tree already has: a pull request
      # changing only README.md paid for the entire suite.
      #
      # An allowlist, for the reason Cargo.toml's `include` is one — a file
      # that arrives later is out until somebody says so. Out is also the safe
      # direction: a check that needed the file fails saying it is missing,
      # where an exclude list that forgot it goes on quietly rebuilding.
      sourceOf = paths: nixpkgs.lib.fileset.toSource {
        root = ./.;
        fileset = nixpkgs.lib.fileset.unions paths;
      };

      # What the compiler, the tests and the tree scans read, and nothing else.
      # Every `include_str!` in the crate points inside tests/, and
      # the tests that start from CARGO_MANIFEST_DIR walk into src/,
      # tests/shims/ and the fixture surfaces beside the A2UI convention page,
      # whose README stays out. benches/ is here because Cargo.toml declares a
      # bench target, and cargo refuses a manifest whose target file is missing.
      # examples/ is here so that the checks compile what is in it.
      a2uiFixtures = nixpkgs.lib.fileset.fileFilter (file: file.hasExt "json") ./docs/a2ui-fixtures;
      source = sourceOf [ ./Cargo.toml ./Cargo.lock ./src ./tests ./benches ./examples a2uiFixtures ];

      # The crate names the version once. The release tag is cut from it and
      # this output is compared against it before anything is published, so a
      # crate on crates.io always has a flake output built from the same source
      # at the same version.
      common = {
        pname = cargoToml.package.name;
        version = cargoToml.package.version;
        src = source;
      };

      # crane strips the crate's own code out of the dependency build but hands
      # the manifests through, so the crate's real version would reach that
      # build in the files and key the graph on the one thing a release changes.
      versionForDeps = "0.0.0";

      # Cargo states a package's name and version on consecutive lines, in the
      # manifest and in the lock entry alike, and that pair is the only place
      # either file names this crate's own version. So a manifest that stops
      # spelling it that way throws: a pin that silently matches nothing reads
      # exactly like one that worked.
      pinnedManifest = file:
        let
          text = builtins.readFile file;
          declaration = version: builtins.concatStringsSep "\n" [
            ''name = "${cargoToml.package.name}"''
            ''version = "${version}"''
          ];
          pinned = builtins.replaceStrings
            [ (declaration cargoToml.package.version) ]
            [ (declaration versionForDeps) ]
            text;
        in
        if pinned == text
        then throw "${builtins.baseNameOf file} no longer states this crate's name and version on consecutive lines, so the dependency graph cannot be pinned off the version"
        else pinned;

      # The dependency graph, compiled on its own and keyed on Cargo.lock rather
      # than on the source, so one compilation serves every later check — which
      # is the whole point, because compiling it is most of what this project
      # waits for. In CI the Actions cache is scoped per branch, so `main` seeds
      # a graph every pull request restores, while a pull request seeds only
      # itself.
      #
      # Naming the source tree in this derivation would put every later edit to
      # it back into the dependency build, so it gets the manifests alone —
      # which is what crane reduces a tree to anyway, plus dummies of the
      # targets Cargo.toml declares.
      #
      # Two of them, because a check reuses artifacts only at the profile it was
      # built at, and the checks are not all at one profile: the package builds
      # and tests at release, while clippy, the dead-code pass and `cargo
      # package`'s verify build all run at dev. Building both is what leaves
      # every check's command exactly as it was.
      artifactsFor = pkgs:
        let
          craneLib = crane.mkLib pkgs;
          depsCommon = common // {
            version = versionForDeps;
            # The artifacts name the vendored crates, and Nix sees a few of those
            # names through the compression and takes them for references. CI's
            # cache uploads a path's whole closure, so that drags every crate
            # along with the dependency build. Nothing needs them: every build
            # that unpacks these artifacts takes the same vendor directory as
            # an input of its own.
            __structuredAttrs = true;
            unsafeDiscardReferences.out = true;
            src = pkgs.runCommand "beady-eye-deps-source" { } ''
              mkdir -p $out
              cp ${pkgs.writeText "Cargo.toml" (pinnedManifest ./Cargo.toml)} $out/Cargo.toml
              cp ${pkgs.writeText "Cargo.lock" (pinnedManifest ./Cargo.lock)} $out/Cargo.lock
            '';
          };
        in
        {
          release = craneLib.buildDepsOnly depsCommon;
          dev = craneLib.buildDepsOnly (depsCommon // {
            pname = "${common.pname}-dev";
            CARGO_PROFILE = "dev";
            # crane checks with the test targets only, but the dead-code pass
            # checks without them, and a dev-dependency can turn on features
            # of a crate both builds share. So this checks both ways.
            buildPhaseCargoCommand = ''
              cargoWithProfile check --locked --all-targets
              cargoWithProfile check --locked
              cargoWithProfile build --locked
            '';
          });
        };

      # The overlay and the per-system outputs are the same package, so a
      # consumer taking either gets what CI built.
      beadyEyeFor = pkgs: (crane.mkLib pkgs).buildPackage (common // {
        cargoArtifacts = (artifactsFor pkgs).release;

        # The tests are the `test` check rather than this build's check phase.
        # Compiled at release they cost more than the build does, and the
        # package installs none of what they compile.
        doCheck = false;

        # The package is named for the crate, the binary for the command.
        meta.mainProgram = "bdi";
      });
      # Not eachDefaultSystem: nixpkgs unstable has dropped x86_64-darwin, so
      # the flake cannot evaluate there. An Intel Mac takes the Release binary,
      # which cargo builds without nix.
      systems = [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" ];
    in
    flake-utils.lib.eachSystem systems (system:
      let
        pkgs = import nixpkgs { inherit system; };

        bd = (pkgs.extend (pkgs.lib.composeExtensions beads.overlays.default
          (final: prev: {
            beads-unwrapped = prev.beads-unwrapped.overrideAttrs (build: {
              # beads' packaging sets go.mod's `go` line to the Go it builds
              # with, and Go refuses a `toolchain` line naming the same one.
              #
              # beads requires thrift v0.24.0, whose five High advisories
              # v0.25.0 fixes. Once beads moves it, these replacements fail,
              # and they and the vendorHash go.
              postPatch = build.postPatch + ''
                go mod edit -toolchain=none
                substituteInPlace go.mod --replace-fail \
                  'github.com/apache/thrift v0.24.0' \
                  'github.com/apache/thrift v0.25.0'
                substituteInPlace go.sum \
                  --replace-fail \
                  'github.com/apache/thrift v0.24.0 h1:zy31L1a49QTNB2bG1BBfMXol3yJrTH975G3pPubQVLQ=' \
                  'github.com/apache/thrift v0.25.0 h1:6LLlvoPjy8Cc/0b5TYRcTR3RZa2W0at3WQRcOkDwVGs=' \
                  --replace-fail \
                  'github.com/apache/thrift v0.24.0/go.mod h1:zPt6WxgvTOM6hF92y8C+MkEM5LMxZuk4JcQOiU4Esvs=' \
                  'github.com/apache/thrift v0.25.0/go.mod h1:4lwyToijD9T70w7GlevFk7FnpY60Wv8I8krMkF6FkAo='
              '';
              vendorHash = "sha256-M28G8P+YwUz4U/UdqE/bSOjKPlOM6FHUgTUPnJFzmvk=";
            });
          }))).beads;

        beady-eye = beadyEyeFor pkgs;
        artifacts = artifactsFor pkgs;

        webDemo = pkgs.writeShellApplication {
          name = "web-demo";
          runtimeInputs = [ beady-eye bd pkgs.bash pkgs.git pkgs.coreutils pkgs.curl pkgs.gnugrep pkgs.gnused ];
          text = ''exec ${./tools/capture}/web-demo.sh "$@"'';
        };

        # What `cargo package` is handed. It builds the tarball Cargo.toml's
        # `include` list selects, and refuses a `readme` it cannot find — but
        # all it does with README.md and LICENSE is copy them, and no part of
        # the check reads a word of either. So it gets a stand-in for both, and
        # rewriting the README stops being a reason to build anything.
        #
        # `pathExists` rather than the paths themselves: naming a path is what
        # would put the file's contents back into the derivation. Deleting one
        # is still refused here rather than at publishing time.
        #
        # benches/ is present for the same reason as in `source`, though the
        # include list leaves it out of the tarball.
        publishedSource =
          let
            copied = [ "README.md" "LICENSE" ];
            absent = builtins.filter (f: !builtins.pathExists (./. + "/${f}")) copied;
            stoodInFor = pkgs.runCommand "published-source" { } ''
              cp -r ${sourceOf [ ./Cargo.toml ./Cargo.lock ./src ./benches ]} "$out"
              chmod -R u+w "$out"
              for file in ${builtins.concatStringsSep " " copied}; do
                echo "Stood in for; see publishedSource in flake.nix." > "$out/$file"
              done
            '';
          in
          nixpkgs.lib.throwIf (absent != [ ])
            ("Cargo.toml's include list names ${builtins.concatStringsSep " and " absent}, "
              + "which cargo package needs and this tree has not got.")
            stoodInFor;

        # Both properties above are silent when they break. Put a documentation
        # file back into either source and every check still passes, on the
        # same command, with the same output — only having built what it was
        # handed already built. Nothing in a green run says which of the two
        # happened, so they have to be stated somewhere they can fail.
        documentationIsNotSource =
          pkgs.runCommand "documentation-is-not-source" { } ''
            carried="$(find ${source} -type f \( -name '*.md' -o -path '*/docs/*' \) \
              ! -path '${source}/docs/a2ui-fixtures/*.json')"
            if [ -n "$carried" ]; then
              echo "The source the checks are built from carries documentation:"
              printf '%s\n' "$carried"
              echo
              echo "Every check hashes the whole of that tree, so a change to any"
              echo "of these rebuilds all of them for a verdict the tree already"
              echo "has. Take it out of \`source\` in flake.nix — the file stays in"
              echo "the repository, it just stops being something a check reads."
              exit 1
            fi

            if ! grep -q 'Stood in for' ${publishedSource}/README.md; then
              echo "The package check has been handed the repository's own README.md."
              echo
              echo "Its contents then decide that check's derivation, so every"
              echo "rewrite of it builds the crate again to learn what the last"
              echo "one already proved. See publishedSource in flake.nix."
              exit 1
            fi

            touch $out
          '';

        # Starts bdi and puts it back whenever the source changes, so a copy
        # left running in a terminal keeps up with what the other seats land.
        #
        # `--wrap-process=none` and the `exec` are load-bearing together.
        # watchexec's default runs the command in a process group of its own,
        # which is a background group on the terminal, and entering raw mode
        # from a background group raises SIGTTOU: bdi stops before it draws
        # anything. Sharing watchexec's own group lifts that — but then the
        # signal that restarts goes to the process watchexec spawned, so that
        # process has to be bdi itself rather than a `cargo run` holding it as
        # a child it would not pass the signal on to.
        #
        # It watches the whole of src/, so a test-only edit restarts the view
        # too. The tests sit in `#[cfg(test)]` modules inside the files they
        # cover, and a filesystem event says which file changed, never which
        # part of it, so nothing can separate them. A restart nobody asked for
        # costs a redraw; a rebuild that never happens leaves the view showing
        # yesterday's build, which is what this exists to prevent. tests/ is
        # left out: an edit there cannot change what the running binary does.
        rerunBdiOnChange = pkgs.writeShellScriptBin "rerun-bdi-on-change" ''
          cd "$(${pkgs.git}/bin/git rev-parse --show-toplevel)" || exit 1
          exec ${pkgs.watchexec}/bin/watchexec \
            --watch src --watch Cargo.toml --restart --wrap-process=none \
            -- 'cargo build --release --quiet && exec target/release/bdi'
        '';

        # `nix flake check` reads the git index, so an untracked file is not in
        # the source it checks and a green result has not compiled it. Refusing
        # the tree the check cannot see all of is what puts that out of reach.
        checkBeforePush = pkgs.writeShellScriptBin "check-before-push" ''
          set -u

          git=${pkgs.git}/bin/git

          cd "$($git rev-parse --show-toplevel)" || exit 1

          dirty="$($git status --porcelain)"
          if [ -n "$dirty" ]; then
            echo "check-before-push: this tree is dirty, so a check of it would not"
            echo "be a check of what you are about to push."
            echo
            printf '%s\n' "$dirty"

            untracked="$($git ls-files --others --exclude-standard)"
            if [ -n "$untracked" ]; then
              echo
              echo "These are untracked, so the check would not see them at all:"
              printf '%s\n' "$untracked"
            fi

            echo
            echo "Commit, then run this again."
            exit 1
          fi

          exec nix flake check -L "$@"
        '';

        # GitHub records `cancelled` for a job its own `timeout-minutes` killed,
        # and there is nothing else to read it off: the run, the job and the log
        # all say exactly what they say for a run somebody cancelled by hand.
        # The check-run annotation is the only place the difference is written
        # down, so this is what tells the two apart. It prints the limit and
        # exits non-zero when the annotations name none.
        limitTheJobExceeded = ''
          limit_the_job_exceeded() {
            ${pkgs.gnugrep}/bin/grep -m1 'exceeded the maximum execution time'
          }
        '';

        # The sentence above is GitHub's, not ours, so nothing in this tree
        # fails when it changes. This is what says the pattern still matches the
        # one that was measured, against both annotation sets from the push that
        # measured it.
        limitTheJobExceededTest = pkgs.runCommand "limit-the-job-exceeded-test" { } ''
          set -u
          ${limitTheJobExceeded}

          timed_out='The job has exceeded the maximum execution time of 1m0s
          The operation was canceled.'
          by_hand='The run was canceled by @GraemeF.
          The operation was canceled.'

          found="$(printf '%s\n' "$timed_out" | limit_the_job_exceeded)" || found=""
          case "$found" in
            *'maximum execution time of 1m0s'*) ;;
            *)
              echo "FAIL: the timeout annotation was not recognised, or its limit"
              echo "was not what came back. Got: '$found'"
              exit 1
              ;;
          esac

          if printf '%s\n' "$by_hand" | limit_the_job_exceeded; then
            echo "FAIL: a run cancelled by hand was read as one that timed out."
            exit 1
          fi

          touch $out
        '';

        # ci.yml's `on.pull_request` comment names the cost: a push and a body
        # edit landing in the same second put two runs of the same workflow
        # into one concurrency group, and the group cancels the older of the
        # two. `createdAt` only carries second resolution, so the two runs
        # tie on it, and `max_by` breaks a tie by array position rather than
        # by which run gh happened to create first — gh's own ordering is not
        # documented, so which one that leaves in front is not reliable
        # either. A run's `databaseId` is assigned in creation order and
        # never ties, so it is what breaks the tie: the later-created run of
        # a tied pair is the one still standing, cancelled or not. Recency
        # still decides everything else, so an old success several runs back
        # is never preferred over a genuinely later cancellation — only ties
        # on `createdAt` itself reach the second key.
        pickRunPerWorkflow = ''
          pick_run_per_workflow() {
            $jq -c 'group_by(.workflowName) | map(max_by([.createdAt, .databaseId]))'
          }
        '';

        # `max_by(.createdAt)` alone breaks a tie by array position, and
        # nothing here controls what order gh hands the tied pair back in —
        # so a fixture has to cover both orderings to show the databaseId
        # tiebreak is what decides it, not a fixture that happens to agree
        # with gh's usual order. This is bdi-7ao.142.12's own shape, invented
        # here rather than captured, per this repo's rule that only invented
        # ground goes in the tree.
        pickRunPerWorkflowTest = pkgs.runCommand "pick-run-per-workflow-test" { } ''
          set -u
          jq=${pkgs.jq}/bin/jq
          ${pickRunPerWorkflow}

          fail() { echo "FAIL: $1"; echo "$got"; exit 1; }

          run() {
            printf '{"workflowName":"%s","conclusion":"%s","createdAt":"%s","databaseId":%s}' \
              "$1" "$2" "$3" "$4"
          }

          # Tied createdAt, cancelled run listed first — the array order a
          # naive tiebreak would already get right, so this alone would not
          # catch a databaseId regression.
          got="$(printf '[%s,%s]' \
              "$(run CI cancelled 2026-09-10T10:00:00Z 1)" \
              "$(run CI in_progress 2026-09-10T10:00:00Z 2)" \
            | pick_run_per_workflow)"
          [ "$(printf '%s' "$got" | $jq '.[0].databaseId')" = 2 ] ||
            fail "did not prefer the live sibling when it was listed second:"

          # The same tie, cancelled run listed last instead — the ordering
          # that trips a bare array-position tiebreak, since the cancelled
          # run now sits where a naive pick would take it.
          got="$(printf '[%s,%s]' \
              "$(run CI in_progress 2026-09-10T10:00:00Z 2)" \
              "$(run CI cancelled 2026-09-10T10:00:00Z 1)" \
            | pick_run_per_workflow)"
          [ "$(printf '%s' "$got" | $jq '.[0].databaseId')" = 2 ] ||
            fail "did not prefer the live sibling when it was listed first:"

          # The same shape, but the sibling has already concluded rather
          # than still running.
          got="$(printf '[%s,%s]' \
              "$(run CI success 2026-09-10T10:00:00Z 2)" \
              "$(run CI cancelled 2026-09-10T10:00:00Z 1)" \
            | pick_run_per_workflow)"
          [ "$(printf '%s' "$got" | $jq '.[0].databaseId')" = 2 ] ||
            fail "did not prefer the finished sibling over the tied cancelled run:"

          # An old success is not a live sibling: a genuinely later
          # cancellation — no tie, no sibling, just a fresh run somebody
          # killed — still reads as cancelled rather than as the stale pass.
          got="$(printf '[%s,%s]' \
              "$(run CI success 2026-01-01T10:00:00Z 1)" \
              "$(run CI cancelled 2026-09-10T10:00:00Z 2)" \
            | pick_run_per_workflow)"
          [ "$(printf '%s' "$got" | $jq -r '.[0].conclusion')" = cancelled ] ||
            fail "preferred a stale old success over a genuinely later cancellation:"

          # Every run in the group was cancelled, so there is no sibling to
          # prefer, and this still answers with one of them rather than
          # losing the group entirely.
          got="$(printf '[%s]' "$(run CI cancelled 2026-09-10T10:00:00Z 1)" \
            | pick_run_per_workflow)"
          [ "$(printf '%s' "$got" | $jq '.[0].databaseId')" = 1 ] ||
            fail "lost the only run when every run in the group was cancelled:"

          # A second workflow's own single run on the same sha stays its own
          # pick, unaffected by the other workflow's tied cancel/live group.
          got="$(printf '[%s,%s,%s]' \
              "$(run CI cancelled 2026-09-10T10:00:00Z 1)" \
              "$(run CI success 2026-09-10T10:00:00Z 2)" \
              "$(run Release success 2026-09-10T10:00:00Z 3)" \
            | pick_run_per_workflow)"
          [ "$(printf '%s' "$got" | $jq 'length')" = 2 ] ||
            fail "did not keep the two workflows' picks separate:"

          touch $out
        '';

        # `gh run list` answers with an empty list for four different reasons
        # and only one of them means "wait", so this has to tell them apart —
        # `read-ci-verdict --help` says how.
        #
        # The fetch is load-bearing. Ancestry measured against a stale
        # `origin/main` calls a superseded commit the tip and sends you back to
        # wait for a run that will never exist, which is the wrong answer this
        # command exists to prevent.
        readCiVerdict = pkgs.writeShellScriptBin "read-ci-verdict" ''
          set -u

          git=${pkgs.git}/bin/git
          gh=${pkgs.gh}/bin/gh
          jq=${pkgs.jq}/bin/jq
          grep=${pkgs.gnugrep}/bin/grep

          ${limitTheJobExceeded}
          ${pickRunPerWorkflow}

          case "''${1:-}" in
            -h|--help)
              cat <<'USAGE'
          read-ci-verdict [<commit-ish>]        (default: HEAD)

          Says whether CI passed for one commit, and exits 0 only for a run
          whose own conclusion is "success".

          GitHub makes one run per push, on the tip, so an empty run list is not
          a verdict and does not always mean wait:

            no run coming       CI runs on pushes to main and on pull requests
                                against it. A commit that is on neither has no
                                run and will never get one.
            conflicted          A pull request is run on a merge of its head
                                and its base, so one GitHub cannot merge gets
                                no run until somebody resolves it.
            not the tip         The verdict belongs to a descendant. This reads
                                that run instead and says whose it is, and a
                                green one that contains your commit exits 0:
                                a run tests a tree rather than a commit, no
                                run will ever test yours alone, and this is
                                the strongest true claim available. It may be
                                green because of what landed after you.
            not started yet     Wait. This one resolves on its own.

          A cancelled run is neither green nor red: the commit has no verdict.
          On a pull request it is the branch moving: a push cancels the run on
          the head it replaced, and the verdict lives on the new head, which
          this names.

          A run cancelled with its head still in place is one of two things,
          and GitHub records them identically — same run conclusion, same job
          conclusion, and a log ending "The operation was canceled." either
          way. Only the check-run annotation says which, so this reads that:

            ran out of time     ci.yml caps the job at timeout-minutes, and a
                                job that reaches the cap is killed and recorded
                                cancelled. Starting it again reproduces
                                whatever hung and spends the cap over again.
            cancelled by hand   Nothing else did it, so it wants starting
                                again.
          USAGE
              exit 0
              ;;
          esac

          cd "$($git rev-parse --show-toplevel)" || exit 1

          ref="''${1:-HEAD}"
          sha="$($git rev-parse --verify --quiet "$ref^{commit}")" || {
            echo "read-ci-verdict: no such commit in this repository: $ref" >&2
            exit 1
          }

          runs_for() {
            $gh run list --commit "$1" --limit 50 \
              --json databaseId,headSha,headBranch,status,conclusion,workflowName,url,createdAt
          }

          runs="$(runs_for "$sha")" || exit 1
          subject="$sha"

          if [ "$(printf '%s' "$runs" | $jq 'length')" -eq 0 ]; then
            $git fetch --quiet origin ||
              echo "read-ci-verdict: could not reach origin, so what follows may be stale" >&2

            # Silence is only readable against a known trigger, and this reads
            # it against one. Say so rather than answer for a workflow this no
            # longer describes.
            workflow="$($git show "$sha:.github/workflows/ci.yml" 2>/dev/null)"
            if ! printf '%s\n' "$workflow" | $grep -q 'branches: \[main\]' ||
               printf '%s\n' "$workflow" | $grep -qE 'paths-ignore|^ *paths:'; then
              echo "NO VERDICT — $sha has no run, and this cannot say why."
              echo "ci.yml no longer triggers on a bare push to main, so silence can"
              echo "now mean a filtered path too. Teach this command the new trigger."
              exit 1
            fi

            if ! $git merge-base --is-ancestor "$sha" origin/main 2>/dev/null; then
              pr="$($gh pr list --state open --limit 100 \
                  --json headRefOid,url,mergeable |
                $jq -r --arg sha "$sha" \
                  'first(.[] | select(.headRefOid == $sha)) |
                   "\(.mergeable) \(.url)"')"
              if [ -n "$pr" ]; then
                url="''${pr#* }"

                # GitHub builds a pull request's run on a merge of the head and
                # the base, so a conflict leaves it with nothing to run and the
                # wait never ends on its own. UNKNOWN is a mergeability it has
                # not computed yet, which does.
                if [ "''${pr%% *}" = CONFLICTING ]; then
                  echo "NO RUN UNTIL YOU RESOLVE IT — $sha heads a pull request that"
                  echo "conflicts with its base, and GitHub runs nothing it cannot merge."
                  echo "  $url"
                  echo "Merge origin/main, resolve, and push. The run follows the push."
                  exit 1
                fi

                echo "NOT STARTED YET — $sha heads an open pull request and has no run."
                echo "  $url"
                echo "This one resolves on its own. Ask again."
                exit 1
              fi

              echo "NO RUN, AND NONE IS COMING — $sha is neither on origin/main nor"
              echo "the head of an open pull request, and CI runs on those two things"
              echo "only. Open a pull request and a run appears."
              exit 1
            fi

            tip="$($git rev-parse origin/main)"
            if [ "$tip" = "$sha" ]; then
              echo "NOT STARTED YET — $sha is the tip of origin/main and has no run."
              echo "This one resolves on its own. Ask again."
              exit 1
            fi

            echo "No run for $sha, and there never will be:"
            echo "it is on origin/main but not the tip, and GitHub makes one run per"
            echo "push. Its verdict lives on the descendant that contains it:"
            echo "  $tip"
            echo
            subject="$tip"
            runs="$(runs_for "$tip")" || exit 1
            if [ "$(printf '%s' "$runs" | $jq 'length')" -eq 0 ]; then
              echo "NO VERDICT — $tip has no run either. Ask again once it does."
              exit 1
            fi
          fi

          stray="$(printf '%s' "$runs" |
            $jq --arg sha "$subject" '[.[] | select(.headSha != $sha)] | length')"
          if [ "$stray" != "0" ]; then
            echo "read-ci-verdict: gh returned a run for another commit; refusing to guess." >&2
            exit 1
          fi

          latest="$(printf '%s' "$runs" | pick_run_per_workflow)"

          printf '%s' "$latest" |
            $jq -r '.[] | "  \(.workflowName): \(.status)/\(if .conclusion == null or .conclusion == "" then "-" else .conclusion end)  \(.url)"'
          echo

          verdict="$(printf '%s' "$latest" | $jq -r '
            if   any(.[]; .status != "completed") then "running"
            elif any(.[]; .conclusion == "failure" or .conclusion == "timed_out"
                          or .conclusion == "startup_failure"
                          or .conclusion == "action_required") then "failed"
            elif any(.[]; .conclusion == "cancelled") then "cancelled"
            elif all(.[]; .conclusion == "skipped") then "skipped"
            elif all(.[]; .conclusion == "success") then "passed"
            else "unclear" end')"

          case "$verdict" in
            passed)
              echo "PASSED — $subject"
              ;;
            failed)
              echo "FAILED — $subject"
              exit 1
              ;;
            cancelled)
              branch="$(printf '%s' "$latest" |
                $jq -r 'first(.[] | select(.conclusion == "cancelled")) | .headBranch')"
              moved="$($gh api "repos/{owner}/{repo}/commits/$subject/pulls" |
                $jq -r --arg sha "$subject" --arg branch "$branch" \
                  'first(.[] | select(.head.ref == $branch and .head.sha != $sha)) |
                   "\(.head.sha) \(.html_url)"')"
              if [ -n "$moved" ]; then
                echo "NO VERDICT — the run for $subject was cancelled because $branch"
                echo "moved on. Its verdict lives on the head that replaced it:"
                echo "  ''${moved%% *}"
                echo "  ''${moved#* }"
                exit 1
              fi

              # Nobody cancelled a run its own timeout killed, so "start it
              # again" is the one instruction that cannot help: the rerun hangs
              # the same way and spends the timeout over again.
              #
              # Every cancelled job of every cancelled run is asked, because one
              # timed-out job among several cancelled ones is still a commit
              # whose rerun will hang, and asking only the first reports the
              # timeout or misses it depending on which order gh answered in.
              #
              # A gh that fails answers with nothing, which is what a run
              # cancelled by hand also answers with, so a question that could
              # not be asked would come out as "start it again". Each call says
              # so instead.
              github_would_not_say() {
                echo "NO VERDICT — a run for $subject was cancelled, and GitHub would"
                echo "not say whether its own timeout did it. That reads exactly like a"
                echo "cancellation by hand, so this is not telling you to start it again."
                echo "Ask again."
                exit 1
              }

              limit=""
              for run in $(printf '%s' "$latest" |
                  $jq -r '.[] | select(.conclusion == "cancelled") | .databaseId'); do
                checks="$($gh api "repos/{owner}/{repo}/actions/runs/$run/jobs" \
                    --jq '.jobs[] | select(.conclusion == "cancelled") | .check_run_url')" ||
                  github_would_not_say
                for check in $checks; do
                  messages="$($gh api "$check/annotations" --jq '.[].message')" ||
                    github_would_not_say
                  if [ -z "$limit" ]; then
                    limit="$(printf '%s\n' "$messages" | limit_the_job_exceeded)" || limit=""
                  fi
                done
              done

              if [ -n "$limit" ]; then
                echo "NO VERDICT — a run for $subject ran itself out of time:"
                echo "  $limit"
                echo "Nothing cancelled it and starting it again reproduces whatever"
                echo "hung. The log names it: libtest prints \"has been running for"
                echo "over 60 seconds\" for a test that never returned, and the job"
                echo "log says only that the operation was canceled."
                exit 1
              fi

              echo "NO VERDICT — a run for $subject was cancelled with $branch still"
              echo "heading there, so nothing superseded it. Start it again."
              exit 1
              ;;
            skipped)
              echo "NO VERDICT — every run for $subject was skipped, so nothing was checked."
              exit 1
              ;;
            running)
              echo "STILL RUNNING — $subject has no conclusion yet."
              exit 1
              ;;
            *)
              echo "NO VERDICT — $subject's runs concluded in a way this command does"
              echo "not recognise. Read them above."
              exit 1
              ;;
          esac
        '';

        # `cargo-mutants --in-diff` exits 0 on a diff it cannot score, and that
        # is the same 0 a run which caught every mutant exits. Two runs reach
        # it, both measured at 27.1.0: a diff holding no mutable production
        # line prints "No mutants to filter" and writes no mutants.out at all,
        # and a diff whose every mutant is unviable prints "No mutants were
        # viable" and writes one whose every scored row is zero. Neither tested
        # the change. This is the count that tells them from a run that did,
        # and it refuses them, so the reader is not the guard.
        #
        # It reads the run's own output directory rather than the repository's,
        # because a vacuous run leaves an earlier mutants.out exactly where it
        # stood — same inode, same counts, and no mutants.out.old beside it —
        # so the tree's copy answers for whichever run last wrote one.
        refuseARunThatScoredNothing = ''
          refuse_a_run_that_scored_nothing() {
            jq=${pkgs.jq}/bin/jq
            outcomes="$1/mutants.out/outcomes.json"

            if [ ! -f "$outcomes" ]; then
              echo "Nothing was scored: the run wrote no $outcomes."
              echo "cargo-mutants writes none when the diff holds no mutable"
              echo "production line, so this says nothing about the change."
              exit 1
            fi

            scored="$($jq '.caught + .missed + .timeout' "$outcomes")"
            if [ "$scored" = 0 ]; then
              echo "Nothing was scored: $($jq -r '"\(.total_mutants) generated, \(.unviable) unviable"' "$outcomes")."
              echo "An unviable mutant does not compile, so it tests nothing,"
              echo "and this says nothing about the change."
              exit 1
            fi

            echo "Scored $scored mutants."
          }
        '';

        # Both runs above pass anybody reading the exit code, so this guard is
        # worth having only if it fires. These are those two runs, reduced to
        # the tally the count is read off. The third row is the control: a
        # guard that refused everything would pass the first two, and nothing
        # in them could tell it apart from one that works.
        refuseARunThatScoredNothingTest =
          pkgs.runCommand "refuse-a-run-that-scored-nothing-test" { } ''
          set -u
          ${refuseARunThatScoredNothing}

          fail() { echo "FAIL: $1"; echo "$output"; exit 1; }

          tally() {
            mkdir -p "$1/mutants.out"
            printf '%s\n' "$2" > "$1/mutants.out/outcomes.json"
          }

          # A diff with no mutable production line. cargo-mutants writes
          # nothing, so the directory it was pointed at stays empty.
          mkdir -p "$TMPDIR/nothing"
          output="$( refuse_a_run_that_scored_nothing "$TMPDIR/nothing" 2>&1 )" &&
            fail "it accepted a run that wrote no tally at all:"
          case "$output" in
            *"wrote no"*) ;;
            *) fail "the refusal did not say the run wrote no tally:" ;;
          esac

          # A diff whose every mutant is unviable. Here there is a tally, and
          # every row of it that means a mutant was tested is zero.
          tally "$TMPDIR/unviable" \
            '{"total_mutants":1,"caught":0,"missed":0,"timeout":0,"unviable":1}'
          output="$( refuse_a_run_that_scored_nothing "$TMPDIR/unviable" 2>&1 )" &&
            fail "it accepted a run whose every mutant was unviable:"
          case "$output" in
            *"1 generated, 1 unviable"*) ;;
            *) fail "the refusal did not say what the run generated:" ;;
          esac

          # A run that tested the change.
          tally "$TMPDIR/scored" \
            '{"total_mutants":5,"caught":4,"missed":1,"timeout":0,"unviable":0}'
          output="$( refuse_a_run_that_scored_nothing "$TMPDIR/scored" 2>&1 )" ||
            fail "it refused a run that scored five mutants:"
          case "$output" in
            *"Scored 5 mutants"*) ;;
            *) fail "it accepted the run without saying what it scored:" ;;
          esac

          touch $out
        '';

        # cargo-mutants copies the working tree and tests that, so the filter
        # has to describe the working tree too. Taken from HEAD it would name
        # committed lines while the uncommitted edits beside them went
        # unmutated, and the run would report a tally for a revision nobody
        # was testing.
        #
        # The merge base rather than the ref itself, which is what `...` means
        # and is the whole of why that form is written everywhere here: a diff
        # against the ref carries in reverse whatever landed on it while you
        # worked, and cargo-mutants scores those lines on your tree as your
        # tally.
        scopeToTheChange = ''
          scope_to_the_change() {
            git=${pkgs.git}/bin/git

            # An untracked file that is not ignored is copied into the tree
            # cargo-mutants tests, and `git diff` cannot see one at all — so a
            # new module's lines would be in the source under test and outside
            # the filter, and nothing would mutate any of them. That is a full
            # tally saying nothing about the file the change is about.
            loose="$($git ls-files --others --exclude-standard -- '*.rs')"
            if [ -n "$loose" ]; then
              echo "These Rust files are untracked, so they are in the tree"
              echo "cargo-mutants tests and out of the diff that scopes it:"
              printf '%s\n' "$loose"
              echo
              echo "Stage them (git add -N is enough) and run this again."
              exit 1
            fi

            base="$($git merge-base "$1" HEAD)" || exit 1
            echo "Scoping to the change since $($git rev-parse --short "$base"), the merge base with $1."
            $git diff "$base" > "$2" || exit 1
          }
        '';

        # Both properties above are silent when they break: a filter naming the
        # wrong revision still produces a diff, still generates mutants, and
        # still prints a tally. These are the two lines that must be in it and
        # the one that must not.
        scopeToTheChangeTest = pkgs.runCommand "scope-to-the-change-test"
          { nativeBuildInputs = [ pkgs.git ]; } ''
          set -u
          ${scopeToTheChange}

          export HOME="$TMPDIR"
          export GIT_CONFIG_GLOBAL="$TMPDIR/gitconfig"
          export GIT_AUTHOR_NAME=fixture GIT_AUTHOR_EMAIL=fixture@example.invalid
          export GIT_COMMITTER_NAME=fixture GIT_COMMITTER_EMAIL=fixture@example.invalid
          git config --global init.defaultBranch main

          repo="$TMPDIR/repo"
          git init --quiet "$repo"
          printf 'base\n' > "$repo/a.txt"
          git -C "$repo" add a.txt
          git -C "$repo" commit --quiet -m base

          git -C "$repo" checkout --quiet -b work
          printf 'a line I committed\n' >> "$repo/a.txt"
          git -C "$repo" commit --quiet -am mine

          # The base moves under the branch, as it does whenever somebody
          # else merges while you work.
          git -C "$repo" checkout --quiet main
          printf 'a line somebody else landed\n' > "$repo/b.txt"
          git -C "$repo" add b.txt
          git -C "$repo" commit --quiet -m theirs
          git -C "$repo" checkout --quiet work

          printf 'a line I have not committed\n' >> "$repo/a.txt"

          ( cd "$repo" && scope_to_the_change main "$TMPDIR/change.diff" )
          scoped="$(cat "$TMPDIR/change.diff")"

          fail() { echo "FAIL: $1"; printf '%s\n' "$scoped"; exit 1; }

          case "$scoped" in
            *"a line I committed"*) ;;
            *) fail "the change I committed was left out of the diff:" ;;
          esac

          # cargo-mutants tests the working tree, so a filter that stops at
          # HEAD leaves this line in the source under test and out of the
          # filter, and nothing mutates it.
          case "$scoped" in
            *"a line I have not committed"*) ;;
            *) fail "the change I had not committed was left out of the diff:" ;;
          esac

          # Taken against the ref rather than the merge base, this arrives in
          # reverse and is scored on your tree as your tally.
          case "$scoped" in
            *"a line somebody else landed"*)
              fail "what landed on the base while I worked is in my diff:" ;;
          esac

          # A new module arrives untracked, and cargo-mutants tests it while
          # git diff cannot see it.
          mkdir -p "$repo/src"
          printf 'pub fn fresh() -> bool { true }\n' > "$repo/src/loose.rs"
          scoped="$( cd "$repo" && scope_to_the_change main "$TMPDIR/change.diff" 2>&1 )" &&
            fail "it scoped a run whose new module was untracked:"
          case "$scoped" in
            *src/loose.rs*) ;;
            *) fail "the refusal did not name the untracked module:" ;;
          esac

          touch $out
        '';


        # The wrapper minted its run directory silently and named it only on
        # the way out, so a seat that backgrounded the run went looking for it
        # — and on a box running two seats, "the newest
        # /tmp/mutation-test-this-change.XXXXXX" is the other seat's run. That
        # happened on 2026-09-03: a seat read a 198-mutant tally belonging to
        # another, and escaped only because the two diffs were flagrantly
        # disjoint. Nothing in the reading disagreed with anything else in it,
        # because the summary line and the file list are both correct about
        # whichever run they come from.
        #
        # So the name carries what tells runs apart, and minting says it
        # aloud. cargo-mutants already names its build tree after the working
        # tree it copied, which under a linked worktree is the worktree's name
        # — the name was in hand at the moment the run directory was minted and
        # went unused. The head sha is the other half, and it is the half a seat
        # cannot recover by reading the run: your own successive runs share a
        # tree, and after a merge that adds no new file two of them hold
        # byte-identical change.diffs, so the diff separates you from a peer
        # and cannot separate you from yourself.
        #
        # Minting and saying are one function because they were two moments,
        # and the gap between them is the whole of the defect. The name is
        # what survives a seat that backgrounds the run behind `| tail`: the
        # line is the convenience, the directory's own name is the guarantee.
        nameTheRunsDirectory = ''
          name_the_runs_directory() {
            git=${pkgs.git}/bin/git

            # Named under /tmp rather than TMPDIR: a seat whose dev shell is
            # too old for this command reaches a current one with `nix develop
            # <ref> --command`, and that shell's TMPDIR is torn down when the
            # command returns, taking the artefacts this points at with it.
            tree="$(printf '%s' "$(basename "$($git rev-parse --show-toplevel)")" |
                      tr -c 'A-Za-z0-9._-' '-')"
            run="$(mktemp -d "/tmp/mutation-test-this-change-$tree-$($git rev-parse --short HEAD).XXXXXX")"

            echo "This run's output directory is $run."
          }
        '';

        # Two runs told apart by their timestamps is what put another seat's
        # tally in front of a reader, so these are the two populations that
        # reading confused — a peer's run and your own earlier one — with the
        # control that says the comparison can come out equal.
        nameTheRunsDirectoryTest = pkgs.runCommand "name-the-runs-directory-test"
          { nativeBuildInputs = [ pkgs.git ]; } ''
          set -u
          ${nameTheRunsDirectory}

          export HOME="$TMPDIR"
          export GIT_CONFIG_GLOBAL="$TMPDIR/gitconfig"
          export GIT_AUTHOR_NAME=fixture GIT_AUTHOR_EMAIL=fixture@example.invalid
          export GIT_COMMITTER_NAME=fixture GIT_COMMITTER_EMAIL=fixture@example.invalid
          git config --global init.defaultBranch main

          fail() { echo "FAIL: $1"; shift; printf '%s\n' "$@"; exit 1; }

          seat() {
            git init --quiet "$TMPDIR/$1"
            printf 'base\n' > "$TMPDIR/$1/a.txt"
            git -C "$TMPDIR/$1" add a.txt
            git -C "$TMPDIR/$1" commit --quiet -m base
          }

          # mktemp's suffix differs whatever else does, so every comparison
          # below is on the name without it.
          stem() { printf '%s' "''${1%.*}"; }

          seat bdi-aid
          seat bdi-yjsj

          cd "$TMPDIR/bdi-aid"
          name_the_runs_directory > "$TMPDIR/said"
          mine="$run"
          said="$(cat "$TMPDIR/said")"

          [ -d "$mine" ] || fail "it named a directory it had not minted:" "$mine"

          # The defect itself: the directory existed and the seat was not told.
          case "$said" in
            *"$mine"*) ;;
            *) fail "minting the directory did not say where it is:" "$said" ;;
          esac

          # A peer's run, minted in the same second as yours.
          cd "$TMPDIR/bdi-yjsj"
          name_the_runs_directory > /dev/null
          theirs="$run"
          [ "$(stem "$(basename "$mine")")" != "$(stem "$(basename "$theirs")")" ] ||
            fail "two seats' runs are named alike:" "$mine" "$theirs"

          # Your own earlier run, on the tree you had before you merged.
          cd "$TMPDIR/bdi-aid"
          printf 'what I merged\n' >> a.txt
          git commit --quiet -am merged
          name_the_runs_directory > /dev/null
          [ "$(stem "$(basename "$mine")")" != "$(stem "$(basename "$run")")" ] ||
            fail "one seat's runs on two trees are named alike:" "$mine" "$run"

          # The control. Nothing above separates a name that carries the seat
          # and the head from one that is simply random per call, because
          # mktemp makes every name unique whatever the stem holds. Two runs
          # of one seat on one tree must therefore land on the same stem.
          earlier="$run"
          name_the_runs_directory > /dev/null
          [ "$(stem "$(basename "$earlier")")" = "$(stem "$(basename "$run")")" ] ||
            fail "the name describes the moment rather than the run:" "$earlier" "$run"

          touch $out
        '';

        # A mutant that does not terminate ends a run in one of two ways, and
        # only one of them leaves a verdict behind, so the timeout in
        # .cargo/mutants.toml and the cap here are both needed.
        #
        # The timeout is what produces the honest word: cargo-mutants kills the
        # test that exceeds it, records TIMEOUT, and goes on to the next
        # mutant. The cap is what keeps the machine while that clock runs.
        #
        # The cap is the one whose limit is easy to miss. Scoring words_of
        # under this bound, the kernel killed the crate's own test binary at
        # 8G and cargo-mutants survived to finish the run — and recorded it
        # `caught`,
        # because `cargo test` exits 101 and nothing tells that from a test
        # which failed honestly. A cap alone turns the pathology into a clean
        # sheet. A short timeout is what reads it as TIMEOUT instead, and on a
        # suite whose baseline is 84 seconds no honest timeout can be short
        # enough to beat the cap to a mutant allocating at 80 MB a second.
        #
        # 8G is an honest clean build of every test binary plus the whole suite
        # measured at 3.2G, with room over it. MemorySwapMax=0 so the bound is
        # on memory rather than on a machine that is alive and paging.
        # OOMPolicy=continue so the kill takes the process that asked rather
        # than everything in the scope, which is what lets the run reach a
        # verdict on the mutants after it.
        #
        # systemd-run is resolved from PATH rather than pinned, because what it
        # talks to is the machine's own service manager and nothing in the
        # closure. Naming pkgs.systemd would stop this flake evaluating on
        # darwin to buy that, and a mac cannot run this command anyway.
        boundTheMachine = ''
          bound_the_machine() {
            if [ -n "''${MUTATION_TEST_BOUND-}" ]; then
              return 0
            fi

            if ! command -v systemd-run > /dev/null 2>&1; then
              echo "There is no systemd-run here, so this run cannot be given a"
              echo "memory bound, and an unbounded one is how mutation testing"
              echo "takes a machine out of memory rather than timing out."
              echo "Refusing to start."
              echo
              echo "A machine with no user service manager cannot run this"
              echo "command. Score the change on one that has, rather than"
              echo "reaching past this for cargo-mutants itself."
              exit 1
            fi

            MUTATION_TEST_BOUND=1
            export MUTATION_TEST_BOUND

            echo "Bounding this run to ''${MUTATION_TEST_MEMORY_MAX:-8G} of memory."
            exec systemd-run --user --scope --quiet \
              -p MemoryMax="''${MUTATION_TEST_MEMORY_MAX:-8G}" \
              -p MemorySwapMax=0 \
              -p OOMPolicy=continue \
              -- "$@"
          }
        '';

        # Two ways this guard passes a reader while protecting nothing. It can
        # hand a working command to a machine it cannot bound, which is the
        # state the whole thing is here to end. Or it can re-enter itself for
        # ever, since what it runs under the scope is the command that
        # establishes the scope.
        #
        # The scope itself is not made here: a nix build has no user service
        # manager, which is exactly the machine the refusal is about. What
        # stands in for one is a systemd-run that records the properties it was
        # asked for and then runs what followed the `--`, so the run reaching
        # the body at all is the re-entry terminating.
        boundTheMachineTest = pkgs.runCommand "bound-the-machine-test" { } ''
          set -u

          fail() { echo "FAIL: $1"; echo "$output"; exit 1; }

          mkdir -p "$TMPDIR/bin"
          {
            echo '#!${pkgs.bash}/bin/bash'
            echo 'printf "%s\n" "$@" > "$TMPDIR/asked"'
            echo 'echo scope >> "$TMPDIR/scopes"'
            # Without this the re-entry it is here to catch would spin rather
            # than fail, and a check that hangs reports nothing to anybody.
            echo 'if [ "$(${pkgs.coreutils}/bin/wc -l < "$TMPDIR/scopes")" -gt 1 ]; then'
            echo '  echo "it asked for a scope from inside its own scope"'
            echo '  exit 1'
            echo 'fi'
            echo 'while [ "$1" != "--" ]; do shift; done'
            echo 'shift'
            echo 'exec "$@"'
          } > "$TMPDIR/bin/systemd-run"
          chmod +x "$TMPDIR/bin/systemd-run"

          {
            echo '#!${pkgs.bash}/bin/bash'
            echo 'set -u'
            cat ${pkgs.writeText "bound-the-machine.sh" boundTheMachine}
            echo 'bound_the_machine "$0" "$@"'
            echo 'echo "the body ran"'
          } > "$TMPDIR/command"
          chmod +x "$TMPDIR/command"

          export PATH="$TMPDIR/bin:$PATH"
          output="$( "$TMPDIR/command" 2>&1 )" ||
            fail "it refused a machine that could bound the run:"

          # Once, rather than once per scope for ever.
          ran="$(printf '%s\n' "$output" | ${pkgs.gnugrep}/bin/grep -c "the body ran")"
          [ "$ran" = 1 ] ||
            fail "the body ran $ran times, so the re-entry does not stop:"

          asked="$(cat "$TMPDIR/asked")"
          for property in MemoryMax=8G MemorySwapMax=0 OOMPolicy=continue --user --scope; do
            case "$asked" in
              *"$property"*) ;;
              *) output="$asked"; fail "the scope was asked for no $property:" ;;
            esac
          done

          # The control: a machine with no user service manager. Without this,
          # a guard that never bounded anything and simply ran the command
          # would pass everything above.
          rm "$TMPDIR/bin/systemd-run"
          output="$( "$TMPDIR/command" 2>&1 )" &&
            fail "it ran unbounded where nothing could bound it:"
          case "$output" in
            *"the body ran"*) fail "it refused and ran the command anyway:" ;;
          esac
          case "$output" in
            *"no systemd-run"*) ;;
            *) fail "the refusal did not say what it could not find:" ;;
          esac
          case "$output" in
            *"reaching past this for cargo-mutants"*) ;;
            *) fail "the refusal did not say what to do instead:" ;;
          esac

          touch $out
        '';

        # The count above only reaches a seat that runs it, so this is the
        # command to score a change with: it scopes the run to the change,
        # gives it an output directory of its own and says which before the
        # run starts, and refuses one that scored nothing. Everything else
        # passes through.
        #
        # The fetch is the one read-ci-verdict needs, for the same reason.
        # Three dots take the merge base, so a stale origin/main takes an older
        # one and hands cargo-mutants whatever landed on the base while you
        # worked — scored on your tree, as your tally. A fetch can lose a race
        # for a ref another worktree is moving, which is no reason to abandon
        # the run, so this names the commit it resolved rather than insisting
        # on one.
        mutationTestThisChange =
          pkgs.writeShellScriptBin "mutation-test-this-change" ''
          set -u

          git=${pkgs.git}/bin/git

          ${boundTheMachine}
          ${refuseARunThatScoredNothing}
          ${scopeToTheChange}
          ${nameTheRunsDirectory}

          bound_the_machine "$0" "$@"

          cd "$($git rev-parse --show-toplevel)" || exit 1

          $git fetch --quiet origin ||
            echo "Could not fetch; origin/main is as you left it."

          name_the_runs_directory
          scope_to_the_change origin/main "$run/change.diff"

          ${pkgs.cargo-mutants}/bin/cargo-mutants mutants \
            --in-diff "$run/change.diff" --output "$run" "$@"
          status=$?

          echo
          refuse_a_run_that_scored_nothing "$run"
          echo "Its artefacts are under $run/mutants.out."

          exit $status
        '';

        # The command above bounds the run it starts and cannot reach a seat
        # that never types its name, and the tool's own name is the one a seat
        # reaches for first. So the shell answers that name with this, which
        # bounds the run the same way and passes it on. `cargo mutants` arrives
        # here too, because cargo resolves a subcommand by looking for
        # `cargo-<name>` on PATH.
        #
        # A cap with no timeout beside it records a mutant `caught` when the
        # kernel killed the test binary, which is the finding boundTheMachine
        # is written around. The timeout is in .cargo/mutants.toml, which
        # cargo-mutants reads however it is started.
        boundTheToolsOwnName = pkgs.writeShellScriptBin "cargo-mutants" ''
          set -u

          ${boundTheMachine}

          bound_the_machine "$0" "$@"

          exec ${pkgs.cargo-mutants}/bin/cargo-mutants "$@"
        '';

        # The PATH is built from rustTools rather than from a list retyped
        # here. That is what makes putting the package back a red instead of a
        # silent regression, and it is what ties this to the shell a
        # contributor actually gets. The systemd-run in front of it is the
        # stand-in boundTheMachineTest describes.
        boundTheToolsOwnNameTest =
          pkgs.runCommand "bound-the-tools-own-name-test" { } ''
          set -u

          fail() { echo "FAIL: $1"; echo "$output"; exit 1; }

          export HOME="$TMPDIR"
          export CARGO_HOME="$TMPDIR/cargo"

          mkdir -p "$TMPDIR/bin"
          {
            echo '#!${pkgs.bash}/bin/bash'
            echo 'printf "%s\n" "$@" > "$TMPDIR/asked"'
            echo 'while [ "$1" != "--" ]; do shift; done'
            echo 'shift'
            echo 'exec "$@"'
          } > "$TMPDIR/bin/systemd-run"
          chmod +x "$TMPDIR/bin/systemd-run"

          export PATH="$TMPDIR/bin:${pkgs.lib.makeBinPath rustTools}"

          output="$( command -v cargo-mutants || true )"
          [ "$output" = "${boundTheToolsOwnName}/bin/cargo-mutants" ] ||
            fail "the shell's cargo-mutants is not the bounded one:"

          reached_the_tool_bounded() {
            case "$output" in
              *"cargo-mutants ${pkgs.cargo-mutants.version}"*) ;;
              *) fail "$1 did not reach cargo-mutants:" ;;
            esac
            case "$(< "$TMPDIR/asked")" in
              *MemoryMax=8G*) ;;
              *) output="$(< "$TMPDIR/asked")"; fail "$1 ran without the memory bound:" ;;
            esac
            ${pkgs.coreutils}/bin/rm "$TMPDIR/asked"
          }

          # What a seat types.
          output="$( cargo-mutants mutants --version 2>&1 )" ||
            fail "the tool's own name refused the run:"
          reached_the_tool_bounded "the tool's own name"

          # What a reader of the cargo book types, which is the same script
          # reached through cargo's subcommand dispatch.
          output="$( cargo mutants --version 2>&1 )" ||
            fail "cargo's subcommand dispatch refused the run:"
          reached_the_tool_bounded "cargo mutants"

          # The control: a machine with nothing to bound the run with. The
          # name refuses there, so the runs above went through the bound
          # rather than around it.
          ${pkgs.coreutils}/bin/rm "$TMPDIR/bin/systemd-run"
          output="$( cargo-mutants mutants --version 2>&1 )" &&
            fail "the tool's own name ran unbounded where nothing could bound it:"
          case "$output" in
            *"cargo-mutants ${pkgs.cargo-mutants.version}"*)
              fail "it refused and ran cargo-mutants anyway:" ;;
          esac

          # PATH above is the shell's own and nothing else, so the last
          # command here has to say where it comes from.
          ${pkgs.coreutils}/bin/touch $out
        '';

        # A guard nobody has watched fire is the shape this project keeps
        # finding, and the dirty-tree refusal is the one guard here that is CI
        # correctness rather than workflow: a green check of a tree nix cannot
        # see all of is a false green.
        checkBeforePushTest = pkgs.runCommand "check-before-push-test"
          { nativeBuildInputs = [ pkgs.git checkBeforePush ]; } ''
          set -u
          export HOME="$TMPDIR"
          export GIT_CONFIG_GLOBAL="$TMPDIR/gitconfig"
          export GIT_AUTHOR_NAME=fixture GIT_AUTHOR_EMAIL=fixture@example.invalid
          export GIT_COMMITTER_NAME=fixture GIT_COMMITTER_EMAIL=fixture@example.invalid
          git config --global init.defaultBranch main

          repo="$TMPDIR/repo"
          git init --quiet "$repo"
          printf 'one\n' > "$repo/a.txt"
          git -C "$repo" add a.txt
          git -C "$repo" commit --quiet -m base
          printf 'scratch\n' > "$repo/notes.txt"

          output="$( cd "$repo" && check-before-push 2>&1 )" && status=0 || status=$?

          fail() { echo "FAIL: $1"; echo "$output"; exit 1; }
          [ "$status" = 1 ] || fail "expected a refusal (exit 1), got $status:"
          case "$output" in
            *notes.txt*) ;;
            *) fail "the refusal did not name the untracked file:" ;;
          esac

          touch $out
        '';

        # A module that never says what it is for is where a second concern
        # moves in unnoticed, so the sentence is what this holds each module
        # to. Nothing stock asks for it: `missing_docs` fires on public items
        # rather than on modules, and under the `testing` feature the module
        # set itself changes.
        modulesStateTheirConcern = pkgs.writeShellScriptBin "modules-state-their-concern" ''
          set -u

          cd "''${1:-.}" || exit 1

          silent="$(find src -name '*.rs' | sort | while IFS= read -r module; do
            head -n 1 "$module" | grep -q '^//!' || printf '  %s\n' "$module"
          done)"

          if [ -n "$silent" ]; then
            echo "These modules do not open by saying what they are for:"
            printf '%s\n' "$silent"
            echo
            echo "Give each a //! on its first line, naming the one concern it holds."
            exit 1
          fi
        '';

        # Every module in this tree already speaks, so the check above passes
        # whether or not it can still find a silent one. This is what says it
        # can.
        modulesStateTheirConcernTest = pkgs.runCommand "modules-state-their-concern-test"
          { nativeBuildInputs = [ modulesStateTheirConcern ]; } ''
          set -u

          tree="$TMPDIR/tree"
          mkdir -p "$tree/src/layer"
          printf '//! What this one is for.\n\nfn spoken() {}\n' > "$tree/src/spoken.rs"
          printf '/// Not the module, only the item.\nfn quiet() {}\n' > "$tree/src/layer/silent.rs"

          output="$( modules-state-their-concern "$tree" 2>&1 )" && status=0 || status=$?

          fail() { echo "FAIL: $1"; echo "$output"; exit 1; }
          [ "$status" = 1 ] || fail "expected a refusal (exit 1), got $status:"
          case "$output" in
            *src/layer/silent.rs*) ;;
            *) fail "the refusal did not name the silent module:" ;;
          esac
          case "$output" in
            *spoken.rs*) fail "it named a module that does say what it is for:" ;;
          esac

          printf '//! What this one is for.\n' > "$tree/src/layer/silent.rs"
          modules-state-their-concern "$tree" ||
            fail "it refused a tree in which every module speaks:"

          touch $out
        '';

        # A colour or a weight spelled at the site that draws it is how this
        # view reached three palettes and six inline greys: each literal is
        # convenient where it is written, and the cost lands on whoever next
        # has to change what a grey means. src/view/palette.rs is the one
        # list, and this is what holds every other module to it.
        #
        # src/view/sgr.rs is exempt. It folds a pane's own escapes back into
        # styles, so the colours it names are the pane's rather than choices
        # of bdi's, and no palette can hold them.
        #
        # Test code is exempt too, and for the opposite reason: a test that
        # pins bd's own 24-bit value, or the escape a pane sent, is the only
        # thing holding the palette to what it is quoting. Route those through
        # the palette and they assert it against itself.
        coloursComeFromThePalette = pkgs.writeShellScriptBin "colours-come-from-the-palette" ''
          set -u

          cd "''${1:-.}" || exit 1

          # A test module is `#[cfg(test)]` at column 0 above an item that
          # opens a block, and it ends at the next line closing one at column
          # 0. Two things sit between the attribute and that item: further
          # attributes, and a bare `mod foo;`, which opens nothing.
          #
          # The two miss in opposite directions. Reading a bare declaration as
          # a block skips every production line after it and says nothing —
          # the failure this check exists to prevent, inside the check.
          # Stopping at an intervening attribute refuses a test module's own
          # literals, which is loud and wrong rather than silent and wrong.
          loose="$(find src -name '*.rs' \
            ! -path 'src/view/palette.rs' \
            ! -path 'src/view/sgr.rs' |
            sort | xargs awk '
              FNR == 1 { in_test = 0; pending = 0 }
              pending && (/^[ \t]*$/ || /^[ \t]*\/\// || /^#\[/) { next }
              pending { pending = 0; if (/\{[ \t]*$/) { in_test = 1 }; next }
              /^#\[cfg\(test\)\]/ { pending = 1; next }
              in_test && /^\}/ { in_test = 0; next }
              in_test { next }
              /Color::|Modifier::/ {
                printf "  %s:%d: %s\n", FILENAME, FNR, $0
              }
            ')"

          if [ -n "$loose" ]; then
            echo "These lines name a colour or a weight outside the palette:"
            printf '%s\n' "$loose"
            echo
            echo "Give it a name in src/view/palette.rs saying what it means,"
            echo "and draw through that. A slot is a Style, so a weight is a"
            echo "slot too. Two slots may hold one value where they are two"
            echo "claims."
            exit 1
          fi
        '';

        # Every module in this tree already draws through the palette, so the
        # check above passes whether or not it can still find a literal. This
        # is what says it can — and that each of the three things it lets
        # through is let through on purpose rather than missed.
        coloursComeFromThePaletteTest = pkgs.runCommand "colours-come-from-the-palette-test"
          { nativeBuildInputs = [ coloursComeFromThePalette ]; } ''
          set -u

          tree="$TMPDIR/tree"
          mkdir -p "$tree/src/view"
          drawn="$tree/src/view/draw.rs"
          printf '//! A module that draws.\n\nfn plain() {}\n' > "$drawn"
          printf '//! The palette.\nconst QUIET: Style = Style::new().fg(Color::DarkGray);\n' \
            > "$tree/src/view/palette.rs"
          printf '//! A pane rewound.\nfn replay() { Color::Red; }\n' > "$tree/src/view/sgr.rs"

          fail() { echo "FAIL: $1"; echo "$output"; exit 1; }

          output="$( colours-come-from-the-palette "$tree" 2>&1 )" && status=0 || status=$?
          [ "$status" = 0 ] ||
            fail "it refused a tree whose only literals are the palette's and sgr.rs's:"

          # A production line, which is the whole point.
          printf '//! A module that draws.\n\nfn plain() { Color::DarkGray; }\n' > "$drawn"
          output="$( colours-come-from-the-palette "$tree" 2>&1 )" && status=0 || status=$?
          [ "$status" = 1 ] || fail "expected a refusal (exit 1), got $status:"
          # Read the listing rather than the whole output: the advice under
          # it names src/view/palette.rs, so a pattern over everything the
          # check said matches the exempt module in every run alike.
          named="$( printf '%s\n' "$output" | grep '^  src/' )"
          case "$named" in
            *src/view/draw.rs:3*) ;;
            *) fail "the refusal did not name the line:" ;;
          esac
          count="$( printf '%s\n' "$named" | grep -c . )"
          [ "$count" = 1 ] ||
            fail "one production line, so one line listed, got $count:"

          # A weight, which a palette of Colors could not have held.
          printf '//! A module that draws.\n\nfn plain() { Modifier::BOLD; }\n' > "$drawn"
          output="$( colours-come-from-the-palette "$tree" 2>&1 )" && status=0 || status=$?
          [ "$status" = 1 ] || fail "it allowed a Modifier outside the palette:"

          # The same literal inside a test module, which is where a value is
          # pinned rather than chosen.
          printf '//! A module that draws.\n\n#[cfg(test)]\nmod tests {\n    fn t() { Color::DarkGray; }\n}\n' \
            > "$drawn"
          output="$( colours-come-from-the-palette "$tree" 2>&1 )" && status=0 || status=$?
          [ "$status" = 0 ] || fail "it refused a literal inside a test module:"

          # A second attribute between `#[cfg(test)]` and the module it is
          # on. The item is still what says where the block opens.
          printf '//! A module that draws.\n\n#[cfg(test)]\n#[allow(clippy::pedantic)]\nmod tests {\n    fn t() { Color::DarkGray; }\n}\n' \
            > "$drawn"
          output="$( colours-come-from-the-palette "$tree" 2>&1 )" && status=0 || status=$?
          [ "$status" = 0 ] ||
            fail "an attribute under #[cfg(test)] hid the test module from it:"

          # The attribute above a bare declaration opens no block, so what
          # follows is production and is still read. Skipping to the next
          # closing brace here would swallow the rest of the file.
          printf '//! A module that draws.\n\n#[cfg(test)]\nmod fixtures;\n\nfn plain() { Color::DarkGray; }\n' \
            > "$drawn"
          output="$( colours-come-from-the-palette "$tree" 2>&1 )" && status=0 || status=$?
          [ "$status" = 1 ] ||
            fail "a bare #[cfg(test)] declaration hid the production line under it:"

          touch $out
        '';

        # A test that walks the selection down the screen has to stop
        # somewhere. Stopping when the code under test reports the screen no
        # longer moves is the form a mutation turns into a hang: cargo-mutants
        # scores the hang as a timeout, and on the tally that reads exactly
        # like a mutant which does not terminate in production. `walk::until`
        # in src/view/walk.rs is the walk counted out before it starts, and
        # this is what keeps the other kind from being written beside it —
        # three seats wrote one anyway, each having read the rule.
        #
        # Scoped to a loop that presses a key rather than to every loop a
        # test writes: a `while let` over a worklist, a test double's server
        # thread, a wait on a deadline — each is left alone while it presses
        # nothing, which is what all three do here. One that does press is
        # refused whatever else bounds it. A bound worth sparing it for is a
        # bound this check would have to trust, and it reads indentation
        # rather than meaning; refusing a loop that had a real bound costs a
        # round trip, sparing a walk costs the tally the defect this exists
        # for. A round trip that was the wrong answer comes back here with a
        # fixture. Production is left alone: the rule is about what a mutation
        # does to a test.
        screenWalksAreBounded = pkgs.writeShellScriptBin "screen-walks-are-bounded" ''
          set -u

          cd "''${1:-.}" || exit 1

          # Rust has no lint for this and nothing off the shelf reads block
          # structure, so this does — by indentation, which rustfmt makes
          # reliable and brace-counting is not, because a format string full
          # of braces is what a test is mostly made of.
          reading='
          function loose(text) {
            return text ~ /(^|[^A-Za-z_])(while|loop)([^A-Za-z_]|$)/
          }
          function trim(text) {
            sub(/^ +/, "", text)
            return text
          }
          function blame(at, text,   key) {
            key = FILENAME ":" at
            if (key in reported) {
              return
            }
            reported[key] = 1
            printf "  %s:%d: %s\n", FILENAME, at, trim(text)
          }
          BEGIN { in_test = whole_file }
          {
            line = $0

            if (line ~ /^[ \t]*$/ || line ~ /^ *\/\//) {
              next
            }

            match(line, /^ */)
            ind = RLENGTH

            # rustfmt breaks a long loop header over several lines and leaves
            # the brace on one of its own, so the line that opens a block is
            # not always the line that says what kind of block it is. The
            # header is every line since the last one that ended something.
            if (header == "") {
              header = line
              header_at = FNR
            } else {
              header = header " " trim(line)
            }

            # A line at this indent has closed every block opened inside it.
            for (i = ind; i <= deepest; i++) {
              openers[i] = ""
            }

            if (in_test && !whole_file && line == closer) {
              in_test = 0
            }

            if (after_cfg_test && line ~ /^ *(pub(\([a-z]+\))? )?mod [A-Za-z_0-9]+ \{$/) {
              in_test = 1
              closer = sprintf("%*s}", ind, "")
            }
            # Attributes stack on the item below them, so one written between
            # the marker and the module it marks does not end the run.
            if (line ~ /^ *#\[cfg\(test\)\]$/) {
              after_cfg_test = 1
            } else if (line !~ /^ *#\[/) {
              after_cfg_test = 0
            }

            if (in_test && line ~ /\.apply\(/) {
              if (loose(header)) {
                blame(header_at, header)
              }
              for (i = 0; i < ind; i++) {
                if (loose(openers[i])) {
                  blame(opened_at[i], openers[i])
                }
              }
            }

            if (line ~ /\{[ \t]*$/) {
              openers[ind] = header
              opened_at[ind] = header_at
              if (ind > deepest) {
                deepest = ind
              }
            }

            if (line ~ /[;{},][ \t]*$/) {
              header = ""
            }
          }
          '

          # A test module can also live in a file of its own, declared
          # `#[cfg(test)] mod name;` where an inline one would have opened a
          # brace. That file is a test all through, and so is everything below
          # it: Rust puts a module's descendants in a directory named after
          # it, so the subtree is the module and a submodule added later
          # arrives already covered.
          declaring='
          function moduledir(path,   dir) {
            dir = path
            if (!sub(/\/(mod|lib|main)\.rs$/, "", dir)) {
              sub(/\.rs$/, "", dir)
            }
            return dir
          }
          function named(text,   name) {
            name = text
            sub(/^.*mod /, "", name)
            sub(/[;{ ]*$/, "", name)
            return name
          }
          # A declaration inside an inline module names a file below that
          # module rather than below the file it is written in, so where it
          # points is the declaration and everything open around it.
          function enclosing(ind,   i, dir) {
            dir = moduledir(FILENAME)
            for (i = 0; i < ind; i++) {
              if (opened[i] != "") {
                dir = dir "/" opened[i]
              }
            }
            return dir
          }
          {
            if ($0 ~ /^[ \t]*$/ || $0 ~ /^ *\/\//) {
              next
            }

            match($0, /^ */)
            ind = RLENGTH

            for (i = ind; i <= deepest; i++) {
              opened[i] = ""
            }

            if ($0 ~ /^ *(pub(\([a-z]+\))? )?mod [A-Za-z_0-9]+ \{$/) {
              opened[ind] = named($0)
              if (ind > deepest) {
                deepest = ind
              }
            } else if (after_cfg_test && $0 ~ /^ *(pub(\([a-z]+\))? )?mod [A-Za-z_0-9]+;$/) {
              print enclosing(ind) "/" named($0)
            }

            if ($0 ~ /^ *#\[cfg\(test\)\]$/) {
              after_cfg_test = 1
            } else if ($0 !~ /^ *#\[/) {
              after_cfg_test = 0
            }
          }
          '

          own_file="$(
            find src -name '*.rs' | sort | while IFS= read -r module; do
              ${pkgs.gawk}/bin/gawk "$declaring" "$module"
            done | while IFS= read -r root; do
              if [ -f "$root.rs" ]; then
                echo "$root.rs"
              fi
              if [ -d "$root" ]; then
                find "$root" -name '*.rs'
              fi
            done | sort -u
          )"

          # Under src/ the tests are the `#[cfg(test)]` modules inside the file
          # they cover, and the files the ones above live in; everything under
          # tests/ is a test all through.
          loose="$( {
            find src -name '*.rs' | sort | while IFS= read -r module; do
              if printf '%s\n' "$own_file" | grep -qxF -- "$module"; then
                whole=1
              else
                whole=0
              fi
              ${pkgs.gawk}/bin/gawk -v whole_file="$whole" "$reading" "$module"
            done
            find tests -name '*.rs' | sort | while IFS= read -r module; do
              ${pkgs.gawk}/bin/gawk -v whole_file=1 "$reading" "$module"
            done
          } )"

          if [ -n "$loose" ]; then
            echo "These tests press a key inside a loop nothing counts out:"
            printf '%s\n' "$loose"
            echo
            echo "A loop that ends when the code under test says the screen stopped"
            echo "moving is a loop a mutation can leave running for ever. The test"
            echo "hangs, cargo-mutants scores a timeout, and the tally cannot tell"
            echo "that from a mutant which does not terminate in production."
            echo
            echo "walk::until in src/view/walk.rs presses inside a count taken before"
            echo "the walk starts, and says which row it never reached. Reach for it."
            exit 1
          fi
        '';

        # Every walk in this tree goes through walk::until, so the check above
        # passes whether or not it can still find one that does not. This is
        # what says it can — and what says it stays quiet about the loops a
        # test is entitled to write.
        screenWalksAreBoundedTest = pkgs.runCommand "screen-walks-are-bounded-test"
          { nativeBuildInputs = [ screenWalksAreBounded ]; } ''
          set -u

          tree="$TMPDIR/tree"
          mkdir -p "$tree/src" "$tree/tests"

          # bdi-7ao.52's own regression, and the same walk spelled as a bare
          # loop — which is the spelling a check that only read `while` would
          # hand the next seat.
          {
            echo "//! A walk production code decides the end of."
            echo "#[cfg(test)]"
            echo "mod tests {"
            echo "    #[test]"
            echo "    fn moving_faster_than_herdr_answers_costs_one_read_at_a_time() {"
            echo "        while shown.apply(Action::Move(Motion::NextRow)) {"
            echo "            moved += 1;"
            echo "        }"
            echo "    }"
            echo "    #[test]"
            echo "    fn the_same_walk_as_a_bare_loop() {"
            echo "        loop {"
            echo "            if !shown.apply(Action::Move(Motion::NextRow)) {"
            echo "                break;"
            echo "            }"
            echo "        }"
            echo "    }"
            echo "}"
          } > "$tree/src/loose.rs"

          # The same walk under a header rustfmt broke over three lines, which
          # leaves the brace opening the block on one of its own. A check that
          # read only the line carrying the brace would let this through.
          {
            echo "//! A loop header rustfmt split across lines."
            echo "#[cfg(test)]"
            echo "mod tests {"
            echo "    #[test]"
            echo "    fn a_walk_under_a_header_rustfmt_broke() {"
            echo "        while shown.settling(Action::Refresh)"
            echo "            && shown.forest.selected_line() < wanted"
            echo "        {"
            echo "            shown.apply(Action::Move(Motion::NextRow));"
            echo "        }"
            echo "    }"
            echo "}"
          } > "$tree/src/split.rs"

          # The counted walk, and a worklist loop — which this rule has
          # nothing to say about, because it presses nothing.
          {
            echo "//! Walks counted out before they start."
            echo "#[cfg(test)]"
            echo "mod tests {"
            echo "    #[test]"
            echo "    fn a_counted_walk_reaches_the_last_row() {"
            echo "        for _ in 0..shown.rows() {"
            echo "            shown.apply(Action::Move(Motion::NextRow));"
            echo "        }"
            echo "    }"
            echo "    #[test]"
            echo "    fn a_worklist_the_test_owns_is_not_a_walk() {"
            echo "        while let Some(node) = walking.pop() {"
            echo "            walking.extend(children(node));"
            echo "        }"
            echo "    }"
            echo "}"
          } > "$tree/src/counted.rs"

          # A loop bounded by a deadline of the test's own, which still
          # presses a key. The bound is real and the refusal is deliberate:
          # this is the rule as it is, so that a seat meeting it reads a
          # decision rather than an oversight.
          {
            echo "//! A press inside a bound the code under test cannot lie about."
            echo "#[cfg(test)]"
            echo "mod tests {"
            echo "    #[test]"
            echo "    fn a_press_waiting_on_a_deadline_is_refused_too() {"
            echo "        while Instant::now() < deadline {"
            echo "            shown.apply(Action::Refresh);"
            echo "        }"
            echo "    }"
            echo "}"
          } > "$tree/src/deadline.rs"

          # Production, which this rule says nothing about: a mutation that
          # hangs it is a mutant that hangs in production, which is a finding
          # rather than a false one.
          {
            echo "//! Production, which the rule says nothing about."
            echo "fn settle(&mut self) {"
            echo "    while self.apply(Action::Refresh) {"
            echo "        self.lay_out();"
            echo "    }"
            echo "}"
          } > "$tree/src/production.rs"

          # A test module in a file of its own, which is what the check could
          # not see into. `inline.rs` carries the same walk where the check has
          # always reached, so a quiet `painted.rs` cannot be read as a check
          # that stopped working; `live.rs` is the sibling in the same
          # directory declared without `#[cfg(test)]`, which says the file is
          # read as a test because of its declaration and not its neighbours.
          mkdir -p "$tree/src/view"
          {
            echo "#[cfg(test)]"
            echo "pub(crate) mod painted;"
            echo ""
            echo "#[cfg(test)]"
            echo "#[allow(dead_code)]"
            echo "pub(crate) mod stacked;"
            echo ""
            echo "pub(crate) mod inline;"
            echo "pub(crate) mod live;"
          } > "$tree/src/view/mod.rs"
          {
            echo "//! A test module that lives in a file of its own."
            echo "fn walk(shown: &mut Shown) {"
            echo "    while shown.apply(Action::Move(Motion::NextRow)) {}"
            echo "}"
          } > "$tree/src/view/painted.rs"
          {
            echo "//! The same walk, where the check has always reached."
            echo "#[cfg(test)]"
            echo "mod tests {"
            echo "    fn walk(shown: &mut Shown) {"
            echo "        while shown.apply(Action::Move(Motion::NextRow)) {}"
            echo "    }"
            echo "}"
          } > "$tree/src/view/inline.rs"
          {
            echo "//! A sibling declared without #[cfg(test)]: production."
            echo "fn settle(&mut self) {"
            echo "    while self.apply(Action::Refresh) {"
            echo "        self.lay_out();"
            echo "    }"
            echo "}"
          } > "$tree/src/view/live.rs"

          # Declared inside an inline module, so Rust looks for it below that
          # module and not below the file the declaration is written in. A
          # pass that read the declaration alone would name a file that is
          # not there and leave the one that is unscanned.
          mkdir -p "$tree/src/view/nested/outer"
          {
            echo "//! A file-backed test module declared inside an inline one."
            echo "pub(crate) mod outer {"
            echo "    #[cfg(test)]"
            echo "    mod deep;"
            echo "}"
          } > "$tree/src/view/nested.rs"
          {
            echo "//! Below the inline module that declares it."
            echo "fn walk(shown: &mut Shown) {"
            echo "    while shown.apply(Action::Move(Motion::NextRow)) {}"
            echo "}"
          } > "$tree/src/view/nested/outer/deep.rs"

          # An attribute of its own between the marker and the module it
          # marks, which is legal on either kind and reads to a scanner as
          # something else standing where the module should have been.
          {
            echo "//! An attribute between the marker and an inline module."
            echo "#[cfg(test)]"
            echo "#[allow(dead_code)]"
            echo "mod tests {"
            echo "    fn walk(shown: &mut Shown) {"
            echo "        while shown.apply(Action::Move(Motion::NextRow)) {}"
            echo "    }"
            echo "}"
          } > "$tree/src/attributed.rs"
          {
            echo "//! An attribute between the marker and a file of its own."
            echo "fn walk(shown: &mut Shown) {"
            echo "    while shown.apply(Action::Move(Motion::NextRow)) {}"
            echo "}"
          } > "$tree/src/view/stacked.rs"

          output="$( screen-walks-are-bounded "$tree" 2>&1 )" && status=0 || status=$?

          fail() { echo "FAIL: $1"; echo "$output"; exit 1; }
          [ "$status" = 1 ] || fail "expected a refusal (exit 1), got $status:"
          case "$output" in
            *"src/loose.rs:6"*) ;;
            *) fail "the refusal did not name the while walking the screen:" ;;
          esac
          case "$output" in
            *"src/loose.rs:12"*) ;;
            *) fail "the refusal did not name the same walk spelled as a loop:" ;;
          esac
          case "$output" in
            *"src/split.rs:6"*) ;;
            *) fail "the refusal did not reach under a header rustfmt broke:" ;;
          esac
          case "$output" in
            *"src/deadline.rs:6"*) ;;
            *) fail "the refusal did not reach a press inside a deadline:" ;;
          esac
          case "$output" in
            *"src/view/painted.rs:3"*) ;;
            *) fail "the refusal did not reach a test module in a file of its own:" ;;
          esac
          case "$output" in
            *"src/view/inline.rs:5"*) ;;
            *) fail "the refusal did not reach the inline walk beside it:" ;;
          esac
          case "$output" in
            *"src/view/nested/outer/deep.rs:3"*) ;;
            *) fail "the refusal did not follow a declaration into an inline module:" ;;
          esac
          case "$output" in
            *"src/attributed.rs:6"*) ;;
            *) fail "an attribute after the marker hid an inline module:" ;;
          esac
          case "$output" in
            *"src/view/stacked.rs:3"*) ;;
            *) fail "an attribute after the marker hid a module in its own file:" ;;
          esac
          case "$output" in
            *counted.rs*) fail "it named a walk that is counted out before it starts:" ;;
          esac
          case "$output" in
            *live.rs*) fail "it named a sibling declared without #[cfg(test)]:" ;;
          esac
          case "$output" in
            *production.rs*) fail "it named production, which this rule is not about:" ;;
          esac

          # A file under tests/ is a test all through, with no #[cfg(test)] to
          # find, so the whole of it is read.
          {
            echo "fn walk_the_screen(forest: &mut Forest) {"
            echo "    while forest.apply(Action::Move(Motion::NextRow)) {}"
            echo "}"
          } > "$tree/tests/integration.rs"

          output="$( screen-walks-are-bounded "$tree" 2>&1 )" && status=0 || status=$?
          [ "$status" = 1 ] || fail "expected a refusal (exit 1), got $status:"
          case "$output" in
            *"tests/integration.rs:2"*) ;;
            *) fail "the refusal did not reach a walk under tests/:" ;;
          esac

          # `view/mod.rs` and `live.rs` stay, so the green below is also what
          # says the check reads a declaration that no longer resolves to a
          # file without complaint.
          rm "$tree/src/loose.rs" "$tree/src/split.rs"
          rm "$tree/src/deadline.rs" "$tree/tests/integration.rs"
          rm "$tree/src/view/painted.rs" "$tree/src/view/inline.rs"
          rm "$tree/src/view/nested/outer/deep.rs"
          rm "$tree/src/attributed.rs" "$tree/src/view/stacked.rs"
          screen-walks-are-bounded "$tree" ||
            fail "it refused a tree in which every walk is counted out:"

          touch $out
        '';

        # The version is written in four places and two of them are held to
        # the crate: `flake.nix` reads it out of `Cargo.toml`, and `cargo
        # publish --locked` refuses a `Cargo.lock` that disagrees. README's
        # flake example is a third, and a bump that forgets it lands green —
        # then the release ships a page telling a reader to pin the tag before
        # the one being released.
        #
        # A pin is any ref written after the repository, because
        # `github:owner/repo` alone is a reader taking whatever is on main,
        # which is what the lines above the example tell them to do. What comes
        # after it has to be the tag for the version the crate declares: a
        # branch or a sha resolves and builds, so nothing else here would ever
        # notice one.
        readmePinsTheVersion = pkgs.writeShellScriptBin "readme-pins-the-version" ''
          set -u

          cd "''${1:-.}" || exit 1

          version="$(awk -F'"' '
            /^\[/ { package = ($0 == "[package]") }
            package && /^version *=/ { print $2; exit }
          ' Cargo.toml)"

          pins="$(grep -oE 'github:CodeForBreakfast/beady-eye/[^"[:space:]]+' README.md |
            sed 's|^github:CodeForBreakfast/beady-eye/||' | sort -u)"

          if [ -z "$pins" ]; then
            echo "README no longer pins the flake input to a release tag."
            echo
            echo "The example a reader copies is the only place the page says to"
            echo "pin one, and the versioning section under Status points back at"
            echo "it. Put a github:CodeForBreakfast/beady-eye/v$version back."
            exit 1
          fi

          # Whoever meets this meets it in a CI log with the guard unread, so
          # each version is on a line naming the file it came from. A sentence
          # holding both wraps, and then a value stands under a label that
          # belongs to the other file.
          wrong="$(printf '%s\n' "$pins" | grep -vxF "v$version" | sed 's/^/  /')"
          if [ -n "$wrong" ]; then
            echo "README pins the flake input to something the crate does not declare."
            echo
            echo "Cargo.toml declares $version."
            echo "README pins:"
            printf '%s\n' "$wrong"
            echo
            echo "So the example reads github:CodeForBreakfast/beady-eye/v$version."
            exit 1
          fi
        '';

        # The README in this tree pins the version it declares, so the check
        # above passes whether or not it can still refuse one. This is what
        # says it can — and that the unpinned references the page opens with
        # are let through on purpose rather than missed.
        readmePinsTheVersionTest = pkgs.runCommand "readme-pins-the-version-test"
          { nativeBuildInputs = [ readmePinsTheVersion ]; } ''
          set -u

          tree="$TMPDIR/tree"
          mkdir -p "$tree"
          printf '[package]\nname = "beady-eye"\nversion = "0.2.0"\n' > "$tree/Cargo.toml"

          readme() { printf '%s\n' "$1" > "$tree/README.md"; }
          pinned='inputs.beady-eye.url = "github:CodeForBreakfast/beady-eye/v0.2.0";'
          unpinned='$ nix run github:CodeForBreakfast/beady-eye'

          fail() { echo "FAIL: $1"; echo "$output"; exit 1; }

          accepts() {
            output="$( readme-pins-the-version "$tree" 2>&1 )" && status=0 || status=$?
            [ "$status" = 0 ] || fail "$1"
          }

          refuses() {
            output="$( readme-pins-the-version "$tree" 2>&1 )" && status=0 || status=$?
            [ "$status" = 1 ] || fail "expected a refusal (exit 1), got $status: $1"
            case "$output" in
              *"$2"*) ;;
              *) fail "the refusal did not say why ($2): $1" ;;
            esac
          }

          readme "$pinned"
          accepts "it refused a README pinning the version the crate declares:"

          # The bump that forgets the README, which is the whole of this.
          readme 'inputs.beady-eye.url = "github:CodeForBreakfast/beady-eye/v0.1.0";'
          refuses "it accepted a pin naming another version:" "v0.1.0"
          readme 'inputs.beady-eye.url = "github:CodeForBreakfast/beady-eye/v0.1.0";'
          refuses "the refusal did not name the version the crate declares:" "0.2.0"

          # A pin is a release tag rather than any ref that resolves. A branch
          # builds, so nothing else here would notice.
          readme 'inputs.beady-eye.url = "github:CodeForBreakfast/beady-eye/main";'
          refuses "it accepted a pin that is not a release tag:" "main"

          # The README with the example taken out of it. Every reading above
          # passes on a page that pins nothing, so this is what holds the
          # example in place rather than merely holding it right.
          readme "$unpinned"
          refuses "it accepted a README that pins nothing at all:" "no longer"

          # The page opens by telling a reader to run the flake without pinning
          # it, five times. Read as pins those would be five refusals on the
          # tree as it stands.
          readme "$unpinned
$pinned"
          accepts "an unpinned reference was read as a pin:"

          touch $out
        '';

        # The herdr plugin manifest is the fourth. Its version is the one herdr
        # shows for the plugin. The bdi it installs is pinned by its [bdi]
        # table, which pin-bdi moves once the release has published.
        pluginDeclaresTheVersion = pkgs.writeShellScriptBin "plugin-declares-the-version" ''
          set -u

          cd "''${1:-.}" || exit 1

          version="$(awk -F'"' '
            /^\[/ { package = ($0 == "[package]") }
            package && /^version *=/ { print $2; exit }
          ' Cargo.toml)"

          declared="$(awk -F'"' '
            /^\[/ { exit }
            /^version *=/ { print $2; exit }
          ' herdr-plugin.toml)"

          if [ "$declared" != "$version" ]; then
            echo "herdr-plugin.toml declares a version the crate does not."
            echo
            echo "Cargo.toml declares $version."
            echo "herdr-plugin.toml declares ''${declared:-no version}."
            echo
            echo "Its top-level version is the plugin's, so it reads"
            echo "version = \"$version\"."
            exit 1
          fi
        '';

        pluginDeclaresTheVersionTest = pkgs.runCommand "plugin-declares-the-version-test"
          { nativeBuildInputs = [ pluginDeclaresTheVersion ]; } ''
          set -u

          tree="$TMPDIR/tree"
          mkdir -p "$tree"
          printf '[package]\nname = "beady-eye"\nversion = "0.2.0"\n' > "$tree/Cargo.toml"

          manifest() {
            printf '%s\n' "id = \"example.plugin\"" "$1" "" \
              '[[panes]]' 'id = "eye"' 'version = "0.2.0"' > "$tree/herdr-plugin.toml"
          }

          fail() { echo "FAIL: $1"; echo "$output"; exit 1; }

          manifest 'version = "0.2.0"'
          output="$( plugin-declares-the-version "$tree" 2>&1 )" ||
            fail "it refused a manifest declaring the version the crate declares:"

          # The bump that forgets the manifest, which is the whole of this.
          manifest 'version = "0.1.0"'
          if output="$( plugin-declares-the-version "$tree" 2>&1 )"; then
            fail "it accepted a manifest declaring another version:"
          fi
          case "$output" in
            *"declares 0.1.0"*"version = \"0.2.0\""*) ;;
            *) fail "the refusal did not name both versions:" ;;
          esac

          # A version under a table belongs to that entry, not the plugin, so a
          # manifest whose top level has none is refused rather than read as
          # matching.
          manifest ""
          if output="$( plugin-declares-the-version "$tree" 2>&1 )"; then
            fail "it read a table's version as the plugin's:"
          fi

          touch $out
        '';

        # A fake GitHub for the tests of what downloads bdi's releases, so they
        # reach no network. curl serves each release asset from $RELEASES and
        # logs every URL asked for in $RELEASES/requested. `publish <version>
        # <contents>` gives every target the same bytes, so one hash pins them
        # all whichever machine runs the test.
        fakeReleases = ''
          export RELEASES="$TMPDIR/releases"
          mkdir -p "$TMPDIR/bin"
          cat > "$TMPDIR/bin/curl" <<'EOF'
          #!${pkgs.runtimeShell}
          url="" out=""
          while [ "$#" -gt 0 ]; do
            case "$1" in
              -o) out="$2"; shift 2 ;;
              --retry | --retry-delay) shift 2 ;;
              -*) shift ;;
              *) url="$1"; shift ;;
            esac
          done
          echo "$url" >> "$RELEASES/requested"
          asset="$RELEASES/''${url#https://github.com/CodeForBreakfast/beady-eye/releases/download/}"
          [ -f "$asset" ] || exit 22
          cp "$asset" "$out"
          EOF
          chmod +x "$TMPDIR/bin/curl"
          export PATH="$TMPDIR/bin:$PATH"

          targets="x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-apple-darwin aarch64-apple-darwin"

          publish() {
            mkdir -p "$RELEASES/v$1"
            for target in $targets; do
              printf '%s\n' "$2" > "$RELEASES/v$1/bdi-$target"
              (cd "$RELEASES/v$1" && sha256sum "bdi-$target" > "bdi-$target.sha256")
            done
          }
        '';

        herdrFetchTest = pkgs.runCommand "herdr-fetch-test" { } ''
          set -u
          ${fakeReleases}

          fail() { echo "FAIL: $1"; echo "$output"; exit 1; }

          publish 0.2.0 "bdi 0.2.0"
          publish 0.3.0 "bdi 0.3.0"
          pinned="$(printf 'bdi 0.2.0\n' | sha256sum | cut -d' ' -f1)"

          # The plugin's own version names a release too, so a fetch that read
          # it instead of the pin would install 0.3.0.
          plugin() {
            rm -rf "$TMPDIR/plugin" "$RELEASES/requested"
            mkdir -p "$TMPDIR/plugin/herdr"
            cp ${sourceOf [ ./herdr ]}/herdr/fetch.sh "$TMPDIR/plugin/herdr/"
            {
              printf '%s\n' 'version = "0.3.0"' "" '[bdi]' 'version = "0.2.0"'
              if [ -n "$1" ]; then
                for target in $targets; do printf '%s =\t"%s"\n' "$target" "$1"; done
              fi
            } > "$TMPDIR/plugin/herdr-plugin.toml"
          }

          plugin "$pinned"
          output="$( sh "$TMPDIR/plugin/herdr/fetch.sh" 2>&1 )" ||
            fail "it refused the release the manifest pins:"
          [ "$(cat "$TMPDIR/plugin/bin/bdi")" = "bdi 0.2.0" ] ||
            fail "it installed something other than the pinned release:"
          if grep -q /v0.3.0/ "$RELEASES/requested"; then
            fail "it fetched from the plugin's version rather than the pin:"
          fi

          # A replaced release replaces its published sha256 as well, and the
          # hash the repo names is what refuses it.
          publish 0.2.0 "a replaced bdi"
          plugin "$pinned"
          if output="$( sh "$TMPDIR/plugin/herdr/fetch.sh" 2>&1 )"; then
            fail "it installed a binary whose hash the manifest does not name:"
          fi
          [ ! -e "$TMPDIR/plugin/bin/bdi" ] ||
            fail "it left the refused binary in bin/:"
          case "$output" in
            *"$pinned"*) ;;
            *) fail "the refusal did not name the hash the manifest pins:" ;;
          esac

          plugin ""
          if output="$( sh "$TMPDIR/plugin/herdr/fetch.sh" 2>&1 )"; then
            fail "it installed a binary the manifest names no hash for:"
          fi
          [ ! -e "$TMPDIR/plugin/bin/bdi" ] ||
            fail "it installed a binary the manifest names no hash for:"

          touch $out
        '';

        # A release's binaries are built after the pull request that versions
        # it, so their hashes reach herdr-plugin.toml in a pull request after
        # the release has published.
        pinBdi = pkgs.writeShellScriptBin "pin-bdi" ''
          set -u
          # curl comes after the caller's PATH, so a test can stand in for GitHub.
          PATH="${pkgs.lib.makeBinPath [ pkgs.coreutils pkgs.gawk ]}:$PATH:${pkgs.curl}/bin"

          if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
            echo "usage: pin-bdi <version> [directory]" >&2
            echo >&2
            echo "Pins herdr-plugin.toml's [bdi] table to the published release <version>," >&2
            echo "writing the sha256 of its binary for each target the table names." >&2
            exit 2
          fi

          version="$1"
          cd "''${2:-.}" || exit 1

          targets="$(awk '
            /^\[/ { bdi = ($0 == "[bdi]"); next }
            bdi && /=/ && !/^[[:space:]]*#/ {
              key = $0
              sub(/[[:space:]]*=.*/, "", key)
              sub(/^[[:space:]]+/, "", key)
              if (key != "version") print key
            }
          ' herdr-plugin.toml)"
          if [ -z "$targets" ]; then
            echo "herdr-plugin.toml has no [bdi] table naming a target, so there is nothing to pin." >&2
            exit 1
          fi

          base="https://github.com/CodeForBreakfast/beady-eye/releases/download/v$version"
          tmp="$(mktemp -d)"
          trap 'rm -rf "$tmp"' EXIT

          fetch() { curl -fsSL --retry 5 --retry-delay 3 --retry-all-errors "$1" -o "$2"; }

          table="version = \"$version\""
          for target in $targets; do
            asset="bdi-$target"
            if ! fetch "$base/$asset" "$tmp/bdi" || ! fetch "$base/$asset.sha256" "$tmp/bdi.sha256"; then
              echo "v$version publishes no $asset with its sha256, so nothing was pinned." >&2
              exit 1
            fi
            actual="$(sha256sum "$tmp/bdi" | cut -d' ' -f1)"
            published="$(cut -d' ' -f1 "$tmp/bdi.sha256")"
            if [ "$actual" != "$published" ]; then
              echo "v$version's $asset is not the binary its published sha256 names, so nothing was pinned." >&2
              echo "Published $published, downloaded $actual." >&2
              exit 1
            fi
            table="$table"$'\n'"$target = \"$actual\""
          done

          # The table's body is replaced whole, up to the next table, which
          # keeps the blank line that set it apart.
          table="$table" awk '
            /^\[/ && pinning { pinning = 0; print "" }
            pinning { next }
            { print }
            $0 == "[bdi]" { print ENVIRON["table"]; pinning = 1 }
          ' herdr-plugin.toml > "$tmp/manifest" || exit 1
          cp "$tmp/manifest" herdr-plugin.toml || exit 1
          echo "Pinned bdi $version in herdr-plugin.toml."
        '';

        pinBdiTest = pkgs.runCommand "pin-bdi-test"
          { nativeBuildInputs = [ pinBdi ]; } ''
          set -u
          ${fakeReleases}

          fail() { echo "FAIL: $1"; echo "$output"; exit 1; }

          tree="$TMPDIR/tree"
          mkdir -p "$tree/herdr"
          cp ${sourceOf [ ./herdr ]}/herdr/fetch.sh "$tree/herdr/"
          {
            printf '%s\n' 'id = "example.plugin"' 'version = "0.2.0"' ""
            printf '%s\n' '# The release fetch.sh installs.' '[bdi]' 'version = "0.1.0"'
            # TOML takes a tab beside the `=` as well as a space.
            for target in $targets; do printf '%s =\t"%s"\n' "$target" stale; done
            printf '%s\n' "" '[[panes]]' 'id = "eye"'
          } > "$tree/herdr-plugin.toml"
          cp "$tree/herdr-plugin.toml" "$TMPDIR/before"

          unchanged() {
            cmp -s "$tree/herdr-plugin.toml" "$TMPDIR/before" ||
              fail "it rewrote the manifest when it $1:"
          }

          # A release missing a target pins nothing, rather than a table that
          # leaves one machine on the release before.
          publish 0.2.0 "bdi 0.2.0"
          rm "$RELEASES/v0.2.0/bdi-x86_64-apple-darwin"
          if output="$( pin-bdi 0.2.0 "$tree" 2>&1 )"; then
            fail "it pinned a release with a target missing:"
          fi
          unchanged "found a target missing"

          # A binary that disagrees with the sha256 published beside it was
          # replaced or corrupted, and pinning it would bless that.
          publish 0.2.0 "bdi 0.2.0"
          printf 'something else\n' > "$RELEASES/v0.2.0/bdi-aarch64-apple-darwin"
          if output="$( pin-bdi 0.2.0 "$tree" 2>&1 )"; then
            fail "it pinned a binary its published sha256 disagrees with:"
          fi
          unchanged "found a binary its published sha256 disagrees with"

          # `nix run` gives it the caller's PATH, which may hold none of the
          # tools it runs, so here the PATH holds only the fake downloader.
          publish 0.2.0 "bdi 0.2.0"
          output="$( PATH="$TMPDIR/bin" ${pinBdi}/bin/pin-bdi 0.2.0 "$tree" 2>&1 )" ||
            fail "it refused a whole release:"
          hash="$(printf 'bdi 0.2.0\n' | sha256sum | cut -d' ' -f1)"
          {
            printf '%s\n' 'id = "example.plugin"' 'version = "0.2.0"' ""
            printf '%s\n' '# The release fetch.sh installs.' '[bdi]' 'version = "0.2.0"'
            for target in $targets; do printf '%s = "%s"\n' "$target" "$hash"; done
            printf '%s\n' "" '[[panes]]' 'id = "eye"'
          } > "$TMPDIR/expected"
          output="$(diff "$TMPDIR/expected" "$tree/herdr-plugin.toml")" ||
            fail "the manifest is not the one pinned to 0.2.0:"

          # What it pins is what herdr's build step then installs.
          output="$( sh "$tree/herdr/fetch.sh" 2>&1 )" ||
            fail "fetch.sh refused the release pin-bdi pinned:"

          printf '%s\n' 'id = "example.plugin"' 'version = "0.2.0"' > "$tree/herdr-plugin.toml"
          cp "$tree/herdr-plugin.toml" "$TMPDIR/before"
          if output="$( pin-bdi 0.2.0 "$tree" 2>&1 )"; then
            fail "it pinned into a manifest with no [bdi] table:"
          fi
          unchanged "had no [bdi] table"

          touch $out
        '';

        # The Claude Code plugin releases on a version of its own, which its
        # plugin.json declares. Its npm package carries it too, and the server
        # bundled from that package reports it. The README's install line pins
        # a plugin tag wherever it carries one.
        claudePluginVersionsAgree = pkgs.writeShellScriptBin "claude-plugin-versions-agree" ''
          set -u

          cd "''${1:-.}" || exit 1
          jq=${pkgs.jq}/bin/jq

          version="$($jq -r .version plugin/.claude-plugin/plugin.json)"

          wrong=""
          disagrees() { wrong="$wrong  $1"$'\n'; }

          packaged="$($jq -r .version plugin/package.json)"
          [ "$packaged" = "$version" ] ||
            disagrees "plugin/package.json declares $packaged."

          for tag in $(grep -oE 'CodeForBreakfast/beady-eye[@#]plugin-v[^[:space:]`"]+' README.md |
            sed 's|.*plugin-v|plugin-v|' | sort -u); do
            [ "$tag" = "plugin-v$version" ] ||
              disagrees "README.md pins the marketplace to $tag."
          done

          if [ -n "$wrong" ]; then
            echo "The Claude Code plugin's version is written somewhere it does not agree."
            echo
            echo "plugin/.claude-plugin/plugin.json declares $version."
            printf '%s' "$wrong"
            echo
            echo "Each of those says $version, and a README pin says plugin-v$version."
            exit 1
          fi
        '';

        claudePluginVersionsAgreeTest = pkgs.runCommand "claude-plugin-versions-agree-test"
          { nativeBuildInputs = [ claudePluginVersionsAgree ]; } ''
          set -u

          tree="$TMPDIR/tree"
          mkdir -p "$tree/plugin/.claude-plugin"

          sites() {
            printf '{ "name": "example", "version": "%s" }\n' "$1" \
              > "$tree/plugin/.claude-plugin/plugin.json"
            printf '{ "name": "@example/server", "version": "%s" }\n' "$2" \
              > "$tree/plugin/package.json"
            printf '%s\n' "$3" > "$tree/README.md"
          }

          fail() { echo "FAIL: $1"; echo "$output"; exit 1; }

          accepts() {
            output="$( claude-plugin-versions-agree "$tree" 2>&1 )" && status=0 || status=$?
            [ "$status" = 0 ] || fail "$1"
          }

          refuses() {
            output="$( claude-plugin-versions-agree "$tree" 2>&1 )" && status=0 || status=$?
            [ "$status" = 1 ] || fail "expected a refusal (exit 1), got $status: $1"
            case "$output" in
              *"$2"*) ;;
              *) fail "the refusal did not say where ($2): $1" ;;
            esac
          }

          pin='$ claude plugin marketplace add CodeForBreakfast/beady-eye@plugin-v0.2.0'

          sites 0.2.0 0.2.0 "$pin"
          accepts "it refused three sites that agree:"

          # A README with no install line pins nothing to disagree with.
          sites 0.2.0 0.2.0 'no pin here'
          accepts "it refused a README that pins no plugin tag:"

          sites 0.2.0 0.1.0 "$pin"
          refuses "it accepted a package left on the previous version:" "plugin/package.json declares 0.1.0"

          sites 0.2.0 0.2.0 \
            '$ claude plugin marketplace add CodeForBreakfast/beady-eye#plugin-v0.1.0'
          refuses "it accepted a README pinning the previous plugin tag:" "to plugin-v0.1.0"

          touch $out
        '';

        # The Release body is RELEASE-NOTES/<version>.md byte for byte, and
        # GitHub renders that body with its hard line break extension on — so a
        # newline inside a paragraph becomes a <br> and the published page
        # shows the file's wrap as ragged short lines. Every other document in
        # this tree is wrapped, so a notes file written like its neighbours is
        # the mistake.
        #
        # A wrap is a line whose successor continues it. Inside a fence the
        # breaks are the content, and RELEASE-NOTES/README.md is a repository
        # document rather than a Release body, so the glob takes the version
        # files and each track's next.md only.
        releaseNotesAreUnwrapped = pkgs.writeShellScriptBin "release-notes-are-unwrapped" ''
          set -u

          cd "''${1:-.}" || exit 1

          files=""
          for file in RELEASE-NOTES/[0-9]*.md RELEASE-NOTES/next.md \
                      RELEASE-NOTES/plugin/[0-9]*.md RELEASE-NOTES/plugin/next.md; do
            [ -e "$file" ] && files="$files $file"
          done

          if [ -z "$files" ]; then
            echo "RELEASE-NOTES/ carries no version file."
            echo
            echo "Every release cuts its body from RELEASE-NOTES/<version>.md, so a"
            echo "scan that reads nothing means the fileset or the name has moved,"
            echo "rather than that the notes are clean."
            exit 1
          fi

          wrapped="$(awk '
            FNR == 1 { fence = 0; held = "" }

            /^```/ { fence = !fence; held = ""; next }
            fence  { next }

            /^[[:space:]]*$/ { held = ""; next }

            {
              starts = /^#/ || /^[[:space:]]*[-*+] / ||
                       /^[[:space:]]*[0-9]+[.)] / || /^>/ || /^\|/ ||
                       /^(-{3,}|\*{3,}|_{3,})$/
              if (held != "" && !starts) print "  " FILENAME ":" heldno ": " held
              held = $0
              heldno = FNR
            }
          ' $files)"

          if [ -n "$wrapped" ]; then
            echo "A release notes file is wrapped, and its Release page shows the wrap."
            echo
            echo "GitHub renders a Release body with hard line breaks on, so every"
            echo "newline inside a paragraph becomes a <br>. Put each paragraph and"
            echo "each bullet on one line; a fenced block keeps its own breaks."
            echo
            echo "Lines a wrap continues:"
            printf '%s\n' "$wrapped"
            exit 1
          fi
        '';

        # The notes files in this tree are unwrapped, so the check above passes
        # whether or not it can still refuse one. This is what says it can —
        # and that a list, a fence and the wrapped README beside them are let
        # through on purpose rather than missed.
        releaseNotesAreUnwrappedTest = pkgs.runCommand "release-notes-are-unwrapped-test"
          { nativeBuildInputs = [ releaseNotesAreUnwrapped ]; } ''
          set -u

          tree="$TMPDIR/tree"
          mkdir -p "$tree/RELEASE-NOTES"

          notes() { cat > "$tree/RELEASE-NOTES/1.0.0.md"; }
          readme() { cat > "$tree/RELEASE-NOTES/README.md"; }

          fail() { echo "FAIL: $1"; echo "$output"; exit 1; }

          accepts() {
            output="$( release-notes-are-unwrapped "$tree" 2>&1 )" && status=0 || status=$?
            [ "$status" = 0 ] || fail "$1"
          }

          refuses() {
            output="$( release-notes-are-unwrapped "$tree" 2>&1 )" && status=0 || status=$?
            [ "$status" = 1 ] || fail "expected a refusal (exit 1), got $status: $1"
            case "$output" in
              *"$2"*) ;;
              *) fail "the refusal did not say why ($2): $1" ;;
            esac
          }

          # Nothing to read is not the same as clean files.
          refuses "it accepted a RELEASE-NOTES holding no version file:" "no version file"

          notes <<'EOF'
bdi 1.0.0

Major release, **0.9.0 → 1.0.0**.

## Highlights

**The tracker is read once per keypress.** A collection of nine trackers no longer costs nine reads to move the selection.

## Maintenance

- The lockfile, and the two crates behind it.
- A shim nothing called any more.
EOF
          accepts "it refused a file that is already one line per paragraph:"

          # The wrap this whole check exists for.
          notes <<'EOF'
bdi 1.0.0

**The tracker is read once per keypress.** A collection of nine trackers
no longer costs nine reads to move the selection.
EOF
          refuses "it accepted a wrapped paragraph:" "wrapped"
          refuses "the refusal did not name the line the wrap continues:" "once per keypress"

          # A continuation indented under a bullet is a wrap as much as a
          # paragraph is, and it is the one a writer produces without noticing.
          notes <<'EOF'
## Maintenance

- The lockfile, and the two crates behind it, neither of which changes
  anything a reader would see.
EOF
          refuses "it accepted a wrapped bullet:" "The lockfile"

          # Consecutive bullets are the false positive that would make this
          # check unusable, because every list is a run of non-blank lines.
          notes <<'EOF'
## Maintenance

- The lockfile, and the two crates behind it.
- A shim nothing called any more.
- The pty tests, which now drain across the reap.
EOF
          accepts "a list was read as a wrapped paragraph:"

          # A nested item is indented like the continuation of a wrapped
          # bullet, so a marker is what tells the two apart rather than the
          # indent.
          notes <<'EOF'
## Maintenance

- The lockfile, and the two crates behind it.
  - One of them reached a major version.
EOF
          accepts "a nested list was read as a wrapped bullet:"

          notes <<'EOF'
## Taking a binary

```console
$ curl -fLO https://example.invalid/bdi
$ chmod +x bdi
$ ./bdi --version
```
EOF
          accepts "a fenced block was read as a wrapped paragraph:"

          # Reading the wrapped README beside the notes would refuse the tree
          # as it stands.
          readme <<'EOF'
One file per release, `RELEASE-NOTES/<version>.md`, where `<version>` is
the `MAJOR.MINOR.PATCH` the release bumps to.
EOF
          accepts "it read the wrapped README beside the notes files:"

          # The coming release's notes are published by every rc before the
          # real release renames them.
          cat > "$tree/RELEASE-NOTES/next.md" <<'EOF'
bdi 1.0.1

**The selection survives a refresh.** A tracker that answers late no
longer moves it.
EOF
          refuses "it accepted a wrapped next-release notes file:" "RELEASE-NOTES/next.md"
          rm "$tree/RELEASE-NOTES/next.md"

          # The Claude Code plugin's notes are a Release body as much as bdi's.
          mkdir "$tree/RELEASE-NOTES/plugin"
          cat > "$tree/RELEASE-NOTES/plugin/0.1.0.md" <<'EOF'
beady-eye plugin 0.1.0

**A session wakes when a bead it watches changes.** It needs the watcher
running on the same machine.
EOF
          refuses "it accepted a wrapped plugin notes file:" "RELEASE-NOTES/plugin/0.1.0.md"
          rm "$tree/RELEASE-NOTES/plugin/0.1.0.md"

          cat > "$tree/RELEASE-NOTES/plugin/next.md" <<'EOF'
beady-eye plugin 0.1.1

**A watch survives a restart.** The watcher reads it back when it
starts.
EOF
          refuses "it accepted a wrapped next-release plugin notes file:" "RELEASE-NOTES/plugin/next.md"

          touch $out
        '';


        # The subject main carries comes from the pull request's title, because
        # this repository squash-merges — so the title is the one string worth
        # refusing, and a branch's own commit messages are squashed away.
        #
        # It cannot be a `checks` entry the way the scans above are. Those read
        # a tree, and neither a commit message nor a pull request title is in
        # one; this is handed a string by the workflow instead. What stays here
        # is the rule and its test, so the only thing ci.yml holds is the
        # trigger.
        conventionalSubject = pkgs.writeShellScriptBin "conventional-subject" ''
          set -u

          title="''${1-}"

          if [ "$#" -ne 1 ]; then
            echo "usage: conventional-subject <title>" >&2
            exit 2
          fi

          types='build|chore|ci|docs|feat|fix|perf|refactor|revert|style|test'
          scopes='collect|app|model|view|tui|ci|flake|docs|tests|deps'

          refuse() {
            echo "This is not a subject main can carry:"
            echo
            echo "  $title"
            echo
            printf '%s\n' "$1"
            exit 1
          }

          # A newline in the title is a body that has been pasted into the
          # subject. Only the line endings are refused: a high byte is not a
          # control character here, and an em dash is ordinary in this repo.
          newline='
'
          carriageReturn="$( printf '\r' )"
          case "$title" in
            *"$newline"* | *"$carriageReturn"*)
              refuse "It has a newline in it, so it is a subject and a body."
              ;;
          esac

          # Read in either case, so a wrong case is told apart from a wrong
          # shape: rule 15 of the specification binds a parser to recognise
          # `Fix:` as the type `fix`, and config-conventional's
          # `type-case: lower-case` is what refuses it afterwards.
          #
          # The character after the colon and space has to be one. A
          # description opening with a blank leaves `firstWord` empty, and an
          # empty first word matches neither the case pattern nor the list of
          # moods, so both of the checks below would pass by describing
          # nothing.
          if ! printf '%s' "$title" | grep -Eq '^[A-Za-z]+(\([A-Za-z0-9_-]+\))?!?: [^[:space:]]'; then
            refuse "Write it as \`type(scope): description\`, or \`type: description\`.
A \`!\` before the colon marks a breaking change.

  types:  ''${types//|/ }
  scopes: ''${scopes//|/ }"
          fi

          type="$( printf '%s' "$title" | sed -E 's/^([A-Za-z]+).*/\1/' )"
          scope="$( printf '%s' "$title" | sed -nE 's/^[A-Za-z]+\(([^)]*)\).*/\1/p' )"
          description="''${title#*: }"

          if printf '%s' "$type$scope" | grep -q '[A-Z]'; then
            refuse "A type and a scope are lower case: \`''${type,,}''${scope:+(''${scope,,})}\`."
          fi

          if ! printf '%s' "$type" | grep -Eq "^($types)$"; then
            refuse "\`$type\` is not one of the types: ''${types//|/ }"
          fi

          if [ -n "$scope" ] && ! printf '%s' "$scope" | grep -Eq "^($scopes)$"; then
            refuse "\`$scope\` is not one of the scopes: ''${scopes//|/ }

The first five are the layers in src/. Leave the scope out rather than
coin one; adding a scope means adding it here too."
          fi

          # subject-full-stop: never. The subject is a label rather than a
          # sentence, and the body is where the sentences go.
          case "$description" in
            *.) refuse "A description does not end in a full stop." ;;
          esac

          # subject-case: never sentence-case. Only an ordinary capitalised
          # first word is refused, so an acronym or a name keeps its capitals
          # — GitHub, CI, README and NO_COLOR all read as written.
          firstWord="''${description%% *}"
          if printf '%s' "$firstWord" | grep -Eq '^[A-Z][a-z]*$'; then
            refuse "A description starts lower case: \`''${firstWord,,}\`, not \`$firstWord\`.
An acronym or a name keeps its capitals."
          fi

          # Imperative mood, which no pattern can read. A suffix cannot stand
          # in for it — `-ing` would refuse `bring`, and `-ed` would refuse
          # `read`, `seed` and `feed`. So the forms that turn up are named
          # instead, which makes this a floor rather than a judge of mood.
          notImperative='adds|added|adding
            addresses|addressed|addressing
            adjusts|adjusted|adjusting
            allows|allowed|allowing
            bumps|bumped|bumping
            changes|changed|changing
            cleans|cleaned|cleaning
            converts|converted|converting
            corrects|corrected|correcting
            creates|created|creating
            deletes|deleted|deleting
            drops|dropped|dropping
            ensures|ensured|ensuring
            extracts|extracted|extracting
            fixes|fixed|fixing
            handles|handled|handling
            implements|implemented|implementing
            improves|improved|improving
            includes|included|including
            introduces|introduced|introducing
            makes|made|making
            merges|merged|merging
            moves|moved|moving
            prevents|prevented|preventing
            refactors|refactored|refactoring
            removes|removed|removing
            renames|renamed|renaming
            replaces|replaced|replacing
            reverts|reverted|reverting
            simplifies|simplified|simplifying
            supports|supported|supporting
            updates|updated|updating
            uses|used|using
            writes|wrote|writing'
          notImperative="$( printf '%s' "$notImperative" | tr -d ' ' | tr '\n' '|' )"
          if printf '%s' "$firstWord" | grep -Eq "^($notImperative)$"; then
            refuse "\`$firstWord\` is not the imperative. A description has to finish the
sentence \"If applied, this commit will …\", so \`draw\` rather than
\`draws\`, \`drew\` or \`drawing\`."
          fi

          limit=72
          if [ "''${#title}" -gt "$limit" ]; then
            refuse "It is ''${#title} characters. The limit is $limit.

Say what changed here and put the reason in the body, in a sentence or
two. A subject this long prints over two lines in \`git log --oneline\`,
in blame and in bisect."
          fi
        '';

        # Every subject this repository takes goes through the check above, so
        # it passes whether or not it can still refuse one. This is what says
        # it can, and that each thing it lets through is let through on
        # purpose.
        conventionalSubjectTest = pkgs.runCommand "conventional-subject-test"
          { nativeBuildInputs = [ conventionalSubject ]; } ''
          set -u

          fail() { echo "FAIL: $1"; echo "$output"; exit 1; }

          accepts() {
            output="$( conventional-subject "$@" 2>&1 )" && status=0 || status=$?
            [ "$status" = 0 ] || fail "it refused \`$1\`:"
          }

          refuses() {
            want="$1"
            shift
            output="$( conventional-subject "$@" 2>&1 )" && status=0 || status=$?
            [ "$status" = 1 ] || fail "expected a refusal (exit 1) of \`$1\`, got $status:"
            case "$output" in
              *"$want"*) ;;
              *) fail "the refusal of \`$1\` did not say why ($want):" ;;
            esac
          }

          # A scope, and no scope, which conventional commits leaves optional.
          accepts "feat(view): draw a bead id in its status colour"
          accepts "docs: say how a reader on a light background says so"

          # The breaking-change marker, with a scope and without.
          accepts "feat!: read every herdr session on the box"
          accepts "fix(collect)!: drop the ambient bd path"

          # Every type and every scope, so the two lists are asserted rather
          # than described. A list that grows without its test growing is the
          # drift this catches.
          for type in build chore ci docs feat fix perf refactor revert style test; do
            accepts "$type: a subject of no particular interest"
          done
          for scope in collect app model view tui ci flake docs tests deps; do
            accepts "fix($scope): a subject of no particular interest"
          done

          # The boundary, from both sides. 72 is the limit rather than the
          # first length refused.
          at72="fix(view): 00000000000000000000000000000000000000000000000000000000000ab"
          [ "''${#at72}" = 72 ] || fail "the fixture is ''${#at72} characters, not 72:"
          accepts "$at72"
          refuses "73 characters" "''${at72}c"

          # The title is the whole subject on this repository, so nothing is
          # added to it before the length is read. A second argument is not
          # accepted at all, rather than quietly ignored, so that a caller
          # still passing a pull request number is told instead of measuring
          # something this does not measure.
          output="$( conventional-subject "fix(view): draw the row" 133 2>&1 )" &&
            status=0 || status=$?
          [ "$status" = 2 ] || fail "expected exit 2 for a second argument, got $status:"

          # The shape.
          refuses "type(scope): description" "A read is a read of bdi's asking"
          refuses "type(scope): description" "fix(view):no space after the colon"
          refuses "type(scope): description" "fix(view): "

          # A description opening with a blank. The first word is then the
          # empty string, which matches neither the case pattern nor any mood
          # in the list — so both of the checks below would pass on a title
          # they are meant to refuse, and say nothing about it.
          refuses "type(scope): description" "fix:  Fixed the row it drew"
          refuses "type(scope): description" "fix(view):  fixes the row"

          # Case. The specification says a parser reads `Fix:` as the type
          # `fix`, so this reads it as one and then refuses it on
          # config-conventional's `type-case: lower-case` — which is a
          # different complaint from a subject that is not a conventional
          # commit at all, and has to say so.
          refuses "lower case" "Fix(view): draw the row"
          refuses "lower case" "fix(View): draw the row"

          # subject-full-stop, and subject-case. A capitalised ordinary word
          # opens none of these; an acronym or a name opens three of them and
          # must survive, or half this repository's vocabulary is unwritable.
          refuses "full stop" "fix(view): draw the row."
          refuses "starts lower case" "fix(view): The reader says what it is"
          refuses "starts lower case" "fix(view): A read is a read of bdi's asking"
          accepts "fix(view): GitHub appends the reference as it squashes"
          accepts "fix(ci): CI seeds its own checks"
          accepts "fix(view): NO_COLOR survives the tail's voice"
          accepts "docs(flake): README says what bdi needs"

          # The imperative. What it refuses are the forms named in the list,
          # and what it must not refuse is an imperative that merely looks like
          # one — `read`, `seed` and `feed` all end in the suffix a lazier
          # check would have used, and `bring` in the other one.
          refuses "not the imperative" "fix(view): fixes the row it drew"
          refuses "not the imperative" "fix(view): fixed the row it drew"
          refuses "not the imperative" "fix(view): fixing the row it drew"
          refuses "not the imperative" "fix(view): updates the badge"
          refuses "not the imperative" "fix(view): made the badge quieter"
          accepts "fix(view): read the row back before drawing it"
          accepts "ci(flake): seed the dependency builds into the cache"
          accepts "fix(collect): feed bd the project it asked about"
          accepts "fix(view): bring the selection back to the fold"

          # A type and a scope outside their lists. Both are the drift the
          # closed sets exist to stop, and each has to name itself.
          refuses "\`improve\` is not one of the types" "improve(view): sharpen a row"
          refuses "\`bead-window\` is not one of the scopes" "fix(bead-window): keep the page"

          # A newline would put a body in the subject. An em dash must not be
          # refused with it: this repository's prose is full of them.
          refuses "newline" "fix(view): a subject
and a second line"
          accepts "fix(view): a subject — with an em dash in it"

          # No argument at all is a misuse of the check rather than a bad
          # subject, and the workflow should not read it as one.
          output="$( conventional-subject 2>&1 )" && status=0 || status=$?
          [ "$status" = 2 ] || fail "expected exit 2 with no argument, got $status:"

          touch $out
        '';

        # The two questions a run's early exit turns on, kept out of the
        # command that asks them so a test can put every answer git and gh
        # can give in front of the decision itself.
        alreadyJudged = ''
          jq=${pkgs.jq}/bin/jq
          sed=${pkgs.gnused}/bin/sed

          # The pull request a squash names, out of the subject GitHub built
          # from its title. Empty where the subject names none, which is a
          # commit that reached main by some route that left no run to read.
          pull_request_in() {
            printf '%s\n' "$1" | $sed -n 's/.*(#\([0-9][0-9]*\))$/\1/p'
          }

          # What `gh run list --workflow ci.yml --commit <head>` said, on
          # stdin. Only that head's own pull request runs answer: a commit can
          # be a branch tip as well, and a run reached that way was handed the
          # tree at the tip rather than the merge of this head with its base.
          #
          # One head carries several runs whenever a title was edited after CI
          # started, and the concurrency group cancels the one it superseded.
          # So this asks whether any run passed rather than what the newest
          # one concluded, and only "success" is a pass — a conclusion GitHub
          # has not invented yet comes back "refused" rather than falling
          # through to one.
          head_run_state() {
            $jq -r --arg sha "$1" '
              [.[] | select(.event == "pull_request" and .headSha == $sha)] as $runs |
              if   ($runs | length) == 0 then "none"
              elif any($runs[]; .status == "completed" and .conclusion == "success") then "success"
              elif any($runs[]; .status != "completed") then "running"
              else "refused" end'
          }
        '';

        # ci.yml calls this where the step used to hold the shell itself, so
        # what decides that a tree is not built is a check in the flake rather
        # than a script only a run ever executes. The workflow keeps the half
        # a tree cannot hold: the event, and the token gh reads.
        #
        # A tree that asks for the very derivations something has already been
        # given a verdict on can only arrive at that same verdict, so the run
        # does not build them. Which trees those are is a question for the
        # flake rather than a list of documentation paths kept in a workflow: a
        # derivation path answers for the source, for flake.nix and for
        # flake.lock at once, so a dependency bump or an edited check is caught
        # by construction.
        #
        # The verdict travels with the derivation rather than with the run that
        # reported it. Two equal drvPath sets are the same build and not a
        # similar one, so a skip here does not weaken what a green
        # `nix flake check` job means: every check the flake declares for that
        # tree has passed. What it stops meaning is that this particular run is
        # where the building happened.
        unbuiltChecks = pkgs.writeShellScriptBin "unbuilt-checks" ''
          set -u

          git=${pkgs.git}/bin/git
          gh=${pkgs.gh}/bin/gh
          mktemp=${pkgs.coreutils}/bin/mktemp
          tar=${pkgs.gnutar}/bin/tar

          ${alreadyJudged}

          case "''${1:-}" in
            -h|--help)
              cat <<'USAGE'
          unbuilt-checks

          Prints "false" where every check this tree declares is a derivation
          something has already had a verdict on, and "true" otherwise. Which
          tree that verdict came from depends on GITHUB_EVENT_NAME:

            pull_request   the branch it targets, whose own push run built it.
            push           the head of the pull request the subject names,
                           whose run main's ruleset required green before the
                           squash could land.

          Anything it cannot decide answers "true", so an unreadable subject,
          an unreachable head and a gh that will not answer each cost a needless
          build rather than leaving a tree nothing has checked.
          USAGE
              exit 0
              ;;
          esac

          if [ "$#" -ne 0 ]; then
            echo "unbuilt-checks: takes no argument, and was given: $*" >&2
            exit 2
          fi

          # Every way out prints one word. The reason goes to stderr, where the
          # run log keeps it beside the decision it explains.
          builds() {
            echo "$1" >&2
            echo true
            exit 0
          }

          event="''${GITHUB_EVENT_NAME:-}"
          case "$event" in
            pull_request|push) ;;
            *) builds "Nothing gives a '$event' event's tree a verdict in advance." ;;
          esac

          cd "$($git rev-parse --show-toplevel)" || exit 1

          if [ "$event" = pull_request ]; then
            judged=origin/main
          else
            number="$(pull_request_in "$($git log -1 --format=%s)")"
            [ -n "$number" ] ||
              builds "This commit's subject names no pull request, so nothing has judged its tree."

            # The merge ref a pull request's run was given is deleted when the
            # pull request merges, so the head is what is left to compare
            # against.
            $git fetch --quiet --no-tags origin "refs/pull/$number/head" ||
              builds "Pull request #$number's head could not be fetched, so its verdict cannot be read."
            judged=FETCH_HEAD

            head="$($git rev-parse FETCH_HEAD)"

            # A head's green is not on its own a verdict on that head's tree:
            # the run was given the merge of it with main as main stood at the
            # time. Where the head contains this commit's parent it is the
            # same tree either way — main only moves forward, so a head
            # holding the parent holds everything main had while the run was
            # going, and the merge the run was handed was the head's own tree.
            #
            # Where the head does not contain it, the branch never saw what
            # main did and that run was given a tree this squash is not. A
            # change on main and its revert straddling a pull request is the
            # shape that reaches here with matching derivations and no build
            # behind them, and this is what refuses it.
            parent="$($git rev-parse --verify --quiet HEAD^)" ||
              builds "This commit has no parent, so nothing here says what main held while that run was going."
            $git merge-base --is-ancestor "$parent" "$head" ||
              builds "Pull request #$number's head does not contain $parent, so its run was given a tree this one is not."
            runs="$($gh run list --workflow ci.yml --commit "$head" --limit 50 \
                      --json databaseId,headSha,status,conclusion,event)" ||
              builds "gh would not say what CI made of pull request #$number's head."

            state="$(printf '%s' "$runs" | head_run_state "$head")"
            [ "$state" = success ] ||
              builds "CI's verdict on pull request #$number's head $head reads $state rather than success."
          fi

          # The nix that evaluates this is the one that ran this script, since
          # it is the same nix that has to build what the answer does not skip.
          derivations() {
            nix eval --json "$1#checks.${system}" \
              --apply 'builtins.mapAttrs (_: check: check.drvPath)'
          }

          # Unpacked rather than checked out, so what is evaluated is the
          # committed tree and nothing this run has since put beside it.
          base="$($mktemp -d)"
          $git archive "$judged" | $tar -x -C "$base" ||
            builds "$judged's tree could not be unpacked."

          here="$(derivations .)" ||
            builds "This tree's checks could not be evaluated."
          [ -n "$here" ] ||
            builds "This tree declares no check, which is not a tree to skip."
          there="$(derivations "path:$base")" ||
            builds "$judged's checks could not be evaluated."

          if [ "$here" = "$there" ]; then
            echo "Every check here is a derivation $judged has already had a verdict on." >&2
            echo false
          else
            echo true
          fi
        '';

        # ci.yml holds the trigger and this holds the decision, the way the
        # conventional-subject rule is split. A step is prose until a run
        # executes it, and the step this replaces decided whether a tree got
        # built with nothing checking that it decided right.
        unbuiltChecksTest = pkgs.runCommand "unbuilt-checks-test"
          { nativeBuildInputs = [ unbuiltChecks ]; } ''
          set -u
          ${alreadyJudged}

          sha=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
          other=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb

          fail() { echo "FAIL: $1"; exit 1; }

          names() {
            got="$(pull_request_in "$2")" || got="(sed refused it)"
            [ "$got" = "$1" ] ||
              fail "the pull request in '$2' read as '$got' rather than '$1'"
          }

          # A squash subject here is the pull request's title with the number
          # GitHub appends to it, so that is what the number is read out of.
          names 41 "feat(tui): retire a notice settled at startup after a minute (#41)"
          names 7 "fix: a subject (#7)"
          names 1234 "chore: a subject (#1234)"

          # A subject that mentions a pull request without being one, and the
          # shapes a commit that reached main some other way arrives in. Each
          # has to come back empty rather than send this to somebody else's
          # run for a verdict on a tree that is not this one.
          names "" "revert: undo what (#41) landed yesterday"
          names "" "fix: a subject"
          names "" "fix: a subject #41"
          names "" "fix: a subject (41)"
          names "" "fix: a subject (#) "

          pull_request_run() {
            printf '{"databaseId":1,"headSha":"%s","status":"%s","conclusion":%s,"event":"pull_request"}' \
              "$1" "$2" "$3"
          }

          push_run() {
            printf '{"databaseId":2,"headSha":"%s","status":"%s","conclusion":%s,"event":"push"}' \
              "$1" "$2" "$3"
          }

          reads() {
            want="$1"
            shift
            got="$(printf '[%s]' "$*" | head_run_state "$sha")" || got="(jq refused it)"
            [ "$got" = "$want" ] ||
              fail "a run list this expected to read as '$want' read as '$got': [$*]"
          }

          reads none
          reads success "$(pull_request_run "$sha" completed '"success"')"
          reads running "$(pull_request_run "$sha" in_progress null)"
          reads running "$(pull_request_run "$sha" queued null)"

          # Every other conclusion GitHub records, and the one it records for
          # a run that finished without reaching one. None of these is a tree
          # anything passed on.
          reads refused "$(pull_request_run "$sha" completed '"failure"')"
          reads refused "$(pull_request_run "$sha" completed '"cancelled"')"
          reads refused "$(pull_request_run "$sha" completed '"timed_out"')"
          reads refused "$(pull_request_run "$sha" completed '"skipped"')"
          reads refused "$(pull_request_run "$sha" completed null)"

          # A conclusion nobody here has heard of asks for a build rather than
          # being read as one, so the day GitHub adds one no tree skips on it.
          reads refused "$(pull_request_run "$sha" completed '"embargoed"')"

          # One head carries several runs whenever a title was edited after
          # CI started, and the concurrency group cancels the one it
          # superseded. Order is gh's, so neither position may be the one
          # that decides.
          reads success \
            "$(pull_request_run "$sha" completed '"cancelled"'), $(pull_request_run "$sha" completed '"success"')"
          reads success \
            "$(pull_request_run "$sha" completed '"success"'), $(pull_request_run "$sha" completed '"cancelled"')"

          # A run still going beside a green one does not unjudge the tree the
          # green one passed.
          reads success \
            "$(pull_request_run "$sha" completed '"success"'), $(pull_request_run "$sha" in_progress null)"

          # Somebody else's head. gh was asked about one commit and answering
          # with another is not a verdict on this tree.
          reads none "$(pull_request_run "$other" completed '"success"')"

          # The same commit reached by a push. That run was given the tree at
          # a branch tip rather than the merge of this head with its base, so
          # it says nothing about what a pull request was judged on.
          reads none "$(push_run "$sha" completed '"success"')"
          reads success \
            "$(push_run "$sha" completed '"failure"'), $(pull_request_run "$sha" completed '"success"')"

          # The three the command decides before it has looked at a tree.
          # Nothing here is in a git repository and none of these needs one.
          output="$( unbuilt-checks --help 2>&1 )" && status=0 || status=$?
          [ "$status" = 0 ] || fail "expected exit 0 for --help, got $status: $output"

          output="$( unbuilt-checks a-tree 2>&1 )" && status=0 || status=$?
          [ "$status" = 2 ] || fail "expected exit 2 for an argument, got $status: $output"

          # An event this cannot name a judged tree for builds, rather than
          # going looking for a verdict that was never taken on anything.
          answer="$( GITHUB_EVENT_NAME=schedule unbuilt-checks 2>/dev/null )" && status=0 || status=$?
          [ "$status" = 0 ] || fail "expected exit 0 for an unknown event, got $status"
          [ "$answer" = true ] ||
            fail "an unknown event answered '$answer' rather than asking for a build"

          touch $out
        '';

        # A release merge starts CI and Release on one commit, and both used to
        # build the same tree. Two verdicts on one tree is the defect: the
        # second build cannot say anything the first did not, and it can
        # disagree with it. So the release job reads CI's verdict instead of
        # taking one of its own, and this is the reading.
        #
        # It stands above an irreversible step, so it is written as a refusal
        # with one way through. Each function names what it found and only
        # "success" is a pass — a conclusion GitHub has not invented yet comes
        # back "refused" rather than falling through to green.
        #
        # A run's own conclusion is not enough on its own. GitHub concludes a
        # run "success" when its jobs were skipped, and ci.yml's
        # conventional-subject job is skipped on every push to main, so the job
        # that builds the tree is asked for by name. Renaming it in ci.yml
        # leaves this lookup empty and stops the release, which is the
        # direction for that mistake to fall.
        # The runs the gate will read a verdict out of, as a jq filter over what
        # `gh run list` answers. Shared so that the run a state is decided from
        # and the run whose jobs are then fetched cannot come apart.
        pushesToMain = ''[.[] | select(.event == "push" and .headBranch == "main")]'';

        ciVerdict = ''
          jq=${pkgs.jq}/bin/jq

          # What `gh run list --workflow ci.yml --commit <sha>` said, on stdin.
          #
          # Only a push to main is a verdict on the tree at that sha. A pull
          # request's run checks out the merge ref rather than the commit, so
          # it was never handed this tree, and `unbuilt-checks` may have let it
          # skip the build besides. Either way it concludes success while
          # proving nothing about a sha on main, and this is where a release
          # would otherwise read one.
          #
          # A push to main's run may skip that build too, where every
          # derivation this tree declares was already judged on the pull
          # request the squash is of. It is still a verdict on this tree.
          # `unbuilt-checks` reads the merge ref clause above as a condition
          # rather than an objection: it takes a pull request's green only
          # where that head contains this commit's parent, which is exactly
          # when the merge the run was handed was the head's own tree. What is
          # left is two equal drvPath sets, and those are the same build
          # rather than a similar one — so a green run says every check the
          # flake declares for this tree has passed, and not that this run is
          # where the building happened.
          #
          # A push to main makes one run, so several is a shape ci.yml cannot
          # produce. It is not a first-element pick, because choosing between
          # two verdicts is the guess this exists to refuse.
          ci_run_state() {
            $jq -r --arg sha "$1" '
              ${pushesToMain} as $push |
              if   length == 0 then "none"
              elif any(.[]; .headSha != $sha) then "stray"
              elif ($push | length) == 0 then "unusable"
              elif ($push | length) > 1 then "several"
              elif any($push[]; .status != "completed") then "running"
              elif all($push[]; .conclusion == "success") then "success"
              elif all($push[]; .conclusion == "cancelled") then "cancelled"
              else "refused" end'
          }

          ci_run_id() {
            $jq -r '${pushesToMain}[0].databaseId'
          }

          # What `gh api repos/{owner}/{repo}/actions/runs/<id>/jobs` said, on
          # stdin. The name is ci.yml's, and the two files have to agree.
          ci_check_job_state() {
            $jq -r '
              [.jobs[] | select(.name == "nix flake check")] as $job |
              if   ($job | length) == 0 then "missing"
              elif ($job | length) > 1 then "several"
              elif all($job[]; .conclusion == "success") then "success"
              else "refused" end'
          }
        '';

        # The release job calls this where it used to run `nix flake check`, so
        # a commit still reaches `cargo publish` only behind a full check of its
        # own tree. What changed is whose check it is.
        #
        # Waiting is the cost of keeping both workflows on the same push. The
        # cap is well inside the release job's own timeout-minutes, so a CI run
        # that never concludes ends here with a sentence rather than at the job
        # limit with none.
        awaitCiVerdict = pkgs.writeShellScriptBin "await-ci-verdict" ''
          set -u

          gh=${pkgs.gh}/bin/gh
          grep=${pkgs.gnugrep}/bin/grep
          date=${pkgs.coreutils}/bin/date
          sleep=${pkgs.coreutils}/bin/sleep

          ${ciVerdict}

          cap=2400
          interval=20

          if [ "$#" -ne 1 ]; then
            echo "usage: await-ci-verdict <full 40-character sha>" >&2
            echo >&2
            echo "Waits until CI has concluded for that commit, and exits 0 only for a" >&2
            echo "run whose own conclusion is success and whose nix flake check job" >&2
            echo "succeeded. Every other answer exits non-zero, silence included." >&2
            exit 2
          fi

          sha="$1"

          # gh answers a short sha with an empty list and exit 0, which is what
          # a commit with no run answers too. Nothing downstream can tell those
          # apart, so the shortening is refused here rather than read as a
          # commit CI has not reached yet.
          if ! printf '%s' "$sha" | $grep -Eq '^[0-9a-f]{40}$'; then
            echo "await-ci-verdict: '$sha' is not a full 40-character sha, and gh answers" >&2
            echo "a short one with an empty list and exit 0 — the same answer it gives for" >&2
            echo "a commit with no run. Pass GITHUB_SHA rather than an abbreviation." >&2
            exit 1
          fi

          deadline=$(( $($date +%s) + cap ))

          while :; do
            runs="$($gh run list --workflow ci.yml --commit "$sha" --limit 20 \
              --json databaseId,headSha,status,conclusion,event,headBranch)" || {
              echo "::error::gh would not list CI's runs for $sha, so this release has no verdict to publish on."
              exit 1
            }

            state="$(printf '%s' "$runs" | ci_run_state "$sha")" || state=unreadable

            case "$state" in
              success) break ;;
              none)    echo "no CI run for $sha yet" ;;
              running) echo "CI has not finished with $sha yet" ;;
              cancelled)
                echo "::error::CI's run for $sha was cancelled, so this commit has no verdict. A cancelled run is neither green nor red, and this release is not going out on one."
                exit 1
                ;;
              unusable)
                echo "::error::CI has run on $sha, but never as a push to main. A pull request's run builds the merge ref rather than this commit, and ci.yml lets it skip the build where its derivations match main's, so its success does not say this tree was checked. Release a commit that is on main."
                exit 1
                ;;
              stray)
                echo "::error::gh answered for a commit other than $sha. Refusing to guess which of those verdicts is this release's."
                exit 1
                ;;
              several)
                echo "::error::gh returned more than one CI run for $sha. ci.yml makes one run per push, so picking between them would be a guess about which tree was checked."
                exit 1
                ;;
              *)
                echo "::error::CI's run for $sha concluded something this cannot read as a pass."
                printf '%s\n' "$runs" >&2
                exit 1
                ;;
            esac

            if [ "$($date +%s)" -ge "$deadline" ]; then
              echo "::error::CI has still not concluded for $sha after $(( cap / 60 )) minutes. Nothing has been tagged or published. Once CI is green, dispatch this workflow with from=publish to release this commit."
              exit 1
            fi

            $sleep "$interval"
          done

          id="$(printf '%s' "$runs" | ci_run_id)"

          jobs="$($gh api "repos/{owner}/{repo}/actions/runs/$id/jobs")" || {
            echo "::error::CI's run $id passed for $sha, but GitHub would not say which of its jobs did. A run conclusion on its own does not say the tree was built, so this refuses rather than assume it."
            exit 1
          }

          job="$(printf '%s' "$jobs" | ci_check_job_state)" || job=unreadable

          case "$job" in
            success) ;;
            missing)
              echo "::error::CI's run $id for $sha has no job named 'nix flake check', so nothing in it says this tree was built. If that job was renamed in ci.yml, rename it in ciVerdict too."
              exit 1
              ;;
            *)
              echo "::error::CI's run $id passed for $sha, but its 'nix flake check' job did not. A run concludes success when its jobs are skipped, and a skipped check is not a checked tree."
              exit 1
              ;;
          esac

          echo "CI's run $id checked $sha and passed."
        '';

        # Nothing in this repository runs a workflow file, so the release's own
        # wiring is read rather than checked. What can be checked is the
        # decision, and this is where it is: every answer GitHub can give,
        # against the exit this repository wants for it.
        #
        # The two-job success fixture is the shape of a real push to main —
        # `nix flake check` succeeded and `conventional subject` was skipped —
        # which is why a run conclusion alone was not enough to read.
        awaitCiVerdictTest = pkgs.runCommand "await-ci-verdict-test"
          { nativeBuildInputs = [ awaitCiVerdict ]; } ''
          set -u
          ${ciVerdict}

          sha=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
          other=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb

          fail() { echo "FAIL: $1"; exit 1; }

          # A push to main, as gh reports one. `conclusion` is JSON, so a run
          # that has not finished is given the null gh actually sends.
          run() {
            printf '{"databaseId":1,"headSha":"%s","status":"%s","conclusion":%s,"event":"push","headBranch":"main"}' \
              "$1" "$2" "$3"
          }

          # The same commit's run as a pull request, which is the shape whose
          # success says least: it may have skipped the build, and what it
          # checked out was the merge ref.
          pull_request_run() {
            printf '{"databaseId":2,"headSha":"%s","status":"%s","conclusion":%s,"event":"pull_request","headBranch":"a-branch"}' \
              "$1" "$2" "$3"
          }

          reads() {
            want="$1"
            shift
            got="$(printf '[%s]' "$*" | ci_run_state "$sha")" || got="(jq refused it)"
            [ "$got" = "$want" ] ||
              fail "a run list this expected to read as '$want' read as '$got': [$*]"
          }

          reads none
          reads running   "$(run "$sha" in_progress null)"
          reads running   "$(run "$sha" queued null)"
          reads success   "$(run "$sha" completed '"success"')"
          reads cancelled "$(run "$sha" completed '"cancelled"')"

          # Every other conclusion GitHub records, and the one it records for a
          # run that finished without reaching one. None of these is a pass and
          # none of them is worth waiting on.
          reads refused "$(run "$sha" completed '"failure"')"
          reads refused "$(run "$sha" completed '"timed_out"')"
          reads refused "$(run "$sha" completed '"startup_failure"')"
          reads refused "$(run "$sha" completed '"action_required"')"
          reads refused "$(run "$sha" completed '"neutral"')"
          reads refused "$(run "$sha" completed '"stale"')"
          reads refused "$(run "$sha" completed '"skipped"')"
          reads refused "$(run "$sha" completed null)"

          # A conclusion nobody here has heard of is refused rather than
          # waited on or passed, so the day GitHub adds one no release goes out
          # on it.
          reads refused "$(run "$sha" completed '"embargoed"')"

          # The verdict belongs to another commit. A green one is still not
          # this release's, and gh answering with it at all is reason enough to
          # stop.
          reads stray "$(run "$other" completed '"success"')"
          reads stray "$(run "$sha" completed '"success"'), $(run "$other" completed '"success"')"

          # Two runs for the one commit is not a shape ci.yml makes, so it is
          # refused rather than resolved by taking the first.
          reads several \
            "$(run "$sha" completed '"success"'), $(run "$sha" completed '"failure"')"

          # Green, for this very commit, and still not a verdict on it. This is
          # what a release dispatched on a pull request's branch would find, and
          # taking it would publish a tree nothing had built.
          reads unusable "$(pull_request_run "$sha" completed '"success"')"
          reads unusable "$(pull_request_run "$sha" in_progress null)"

          # Where main's own run is there too, that one answers. A pull
          # request's run neither adds to it nor makes it ambiguous, so a
          # branch pushed at a commit that is already on main still releases.
          reads success \
            "$(run "$sha" completed '"success"'), $(pull_request_run "$sha" completed '"failure"')"

          # And the jobs are then fetched for main's run rather than for
          # whichever gh happened to list first.
          id="$(printf '[%s]' \
            "$(pull_request_run "$sha" completed '"failure"'), $(run "$sha" completed '"success"')" \
            | ci_run_id)"
          [ "$id" = 1 ] || fail "expected the push to main's run id, got '$id'"

          jobs() {
            got="$(printf '{"jobs":[%s]}' "$2" | ci_check_job_state)" || got="(jq refused it)"
            [ "$got" = "$1" ] ||
              fail "a job list this expected to read as '$1' read as '$got': $2"
          }

          check='{"name":"nix flake check","conclusion":"success"}'
          subject='{"name":"conventional subject","conclusion":"skipped"}'

          jobs success "$check,$subject"

          # The hole a run conclusion leaves. GitHub concludes the run success
          # in both of these, and in neither was the tree built.
          jobs refused '{"name":"nix flake check","conclusion":"skipped"},'"$subject"
          jobs refused '{"name":"nix flake check","conclusion":"failure"},'"$subject"

          # ci.yml renamed the job. The lookup empties and the release stops,
          # rather than reading a run with no check in it as a checked tree.
          jobs missing "$subject"
          jobs several "$check,$check"

          # The two the script decides on its own, before it has asked GitHub
          # anything.
          output="$( await-ci-verdict 2b487e6 2>&1 )" && status=0 || status=$?
          [ "$status" = 1 ] || fail "expected exit 1 for a short sha, got $status: $output"
          case "$output" in
            *"empty list"*) ;;
            *) fail "the short-sha refusal did not say what gh answers one with: $output" ;;
          esac

          output="$( await-ci-verdict 2>&1 )" && status=0 || status=$?
          [ "$status" = 2 ] || fail "expected exit 2 with no argument, got $status: $output"

          touch $out
        '';

        # A formula in homebrew-core is version-bumped by Homebrew's own bot,
        # which is the one service a tap does not come with. So the tap serves
        # whatever version was last written into it, and this is what writes the
        # next one: the release cuts the formula rather than a maintainer
        # editing a version and four checksums by hand and nothing noticing
        # when they do not.
        #
        # The checksums are read from the files the release downloaded beside
        # the binaries it is announcing, so nothing is hashed twice and nothing
        # is fetched in order to be hashed.
        tapFormula = pkgs.writeShellScriptBin "tap-formula" ''
          set -u

          grep=${pkgs.gnugrep}/bin/grep

          if [ "$#" -ne 2 ]; then
            echo "usage: tap-formula <version> <directory of release assets>" >&2
            echo >&2
            echo "Writes Formula/bdi.rb for that version to stdout, taking each" >&2
            echo "checksum from the bdi-<target>.sha256 beside its binary." >&2
            exit 2
          fi

          version="$1"
          assets="$2"

          # A checksum that could not be read would otherwise reach the formula
          # as the empty string, or as the one before it, and brew would report
          # a mismatch against a download nobody can reproduce. So each is read
          # into a variable of its own and asserted there, rather than
          # substituted where it is used.
          sum=""
          checksum() {
            file="$assets/bdi-$1.sha256"
            if [ ! -f "$file" ]; then
              echo "tap-formula: $file is not there, so this release has no checksum for $1." >&2
              exit 1
            fi
            sum=""
            read -r sum _ < "$file" || true
            if ! printf '%s' "$sum" | $grep -Eq '^[0-9a-f]{64}$'; then
              echo "tap-formula: $file does not open with a sha256: '$sum'" >&2
              exit 1
            fi
          }

          checksum aarch64-apple-darwin
          macos_arm="$sum"
          checksum x86_64-apple-darwin
          macos_intel="$sum"
          checksum aarch64-unknown-linux-musl
          linux_arm="$sum"
          checksum x86_64-unknown-linux-musl
          linux_intel="$sum"

          releases=https://github.com/CodeForBreakfast/beady-eye/releases/download

          cat <<EOF
          class Bdi < Formula
            desc "${flakeDescription}"
            homepage "https://github.com/CodeForBreakfast/beady-eye"
            license "Apache-2.0"

            on_macos do
              on_arm do
                url "$releases/v$version/bdi-aarch64-apple-darwin"
                sha256 "$macos_arm"
              end

              on_intel do
                url "$releases/v$version/bdi-x86_64-apple-darwin"
                sha256 "$macos_intel"
              end
            end

            on_linux do
              on_arm do
                url "$releases/v$version/bdi-aarch64-unknown-linux-musl"
                sha256 "$linux_arm"
              end

              on_intel do
                url "$releases/v$version/bdi-x86_64-unknown-linux-musl"
                sha256 "$linux_intel"
              end
            end

            def install
              bin.install Dir["bdi-*"].first => "bdi"
            end

            test do
              assert_match "bdi #{version}", shell_output("#{bin}/bdi --version")
            end
          end
          EOF
        '';

        # bdi as homelab runs it, with what it shells out to: gh and bd, git for
        # finding a project's worktrees, and a shell with coreutils for a
        # `credential_command`. It is built for Linux hosts only, because the
        # cluster that runs it is amd64.
        #
        # git there only reads a local repository, so it is built without the
        # http and https transports, which are all that bring openssl into the
        # image.
        imageGit = pkgs.gitMinimal.overrideAttrs (git: {
          buildInputs = builtins.filter (p: p != pkgs.openssl && p != pkgs.curl)
            git.buildInputs;
          makeFlags = git.makeFlags ++ [ "NO_OPENSSL=1" "NO_CURL=1" ];
        });
        imageRoot = pkgs.buildEnv {
          name = "beady-eye-image-root";
          paths = [
            beady-eye
            pkgs.gh
            bd
            imageGit
            pkgs.bash
            pkgs.coreutils
            pkgs.cacert
            pkgs.tini
          ];
        };

        # bd starts children it never waits for, such as its metrics flusher
        # and its database proxy, and each outlives the bd that started it. An
        # orphan goes to PID 1, and bdi reaps only its own children, so bdi as
        # PID 1 would keep every one as a zombie. tini reaps them instead.
        imageInit = [ "/bin/tini" "--" ];

        image = pkgs.dockerTools.buildLayeredImage {
          name = "ghcr.io/codeforbreakfast/beady-eye";
          tag = common.version;
          contents = [ imageRoot ];
          config = {
            Entrypoint = imageInit ++ [ "/bin/bdi" ];
            Env = [ "PATH=/bin" ];
            # What links the package on ghcr.io to this repository, and so
            # lets this repository's workflow token push to it.
            Labels."org.opencontainers.image.source" =
              "https://github.com/CodeForBreakfast/beady-eye";
          };
        };

        # Building the image proves only that it has layers. What a pod needs
        # is every command bdi spawns on the PATH the image sets, so each is
        # run from the root the image is made of, with nothing else on PATH.
        #
        # The build is PID 1 in the sandbox, as bdi is in a pod, so it last
        # execs the image's init over a stand-in for bdi: a process that orphans
        # a child and reaps nothing. The output is written only if no zombie is
        # left with PID 1 for its parent.
        imageTest = pkgs.runCommand "image-test" { } ''
          set -eu
          export HOME="$TMPDIR"
          export PATH=${imageRoot}/bin
          bdi --version
          gh --version
          bd --version
          git --version
          git init -q "$TMPDIR/repo"
          git -C "$TMPDIR/repo" worktree list
          sh -c 'cat /dev/null'
          if ${pkgs.gnugrep}/bin/grep -- '-openssl-' ${pkgs.writeClosure [ imageRoot ]}; then
            echo "the image carries openssl, and nothing bdi runs there needs it" >&2
            exit 1
          fi
          modules="$(${pkgs.go}/bin/go version -m ${imageRoot}/bin/bd)"
          thrift="$(${pkgs.gawk}/bin/awk '$2 == "github.com/apache/thrift" { print $3 }' <<< "$modules")"
          if [ -n "$thrift" ] &&
            [ "$(printf '%s\n' v0.25.0 "$thrift" | tr - '~' | sort -V | head -n 1)" != v0.25.0 ]; then
            echo "the image's bd carries thrift $thrift, and v0.25.0 is the first without CVE-2026-63772, CVE-2026-66055, CVE-2026-82458, CVE-2026-83663 and CVE-2026-94637" >&2
            exit 1
          fi
          test -e ${image}
          if [ "$$" != 1 ]; then
            echo "image-test needs the build sandbox, where the build is PID 1" >&2
            exit 1
          fi
          export out
          exec ${imageRoot}${builtins.head imageInit} ${pkgs.lib.escapeShellArgs (builtins.tail imageInit)} bash -c '
            (bash -c "exit 0" &)
            (
              sleep 1
              for s in /proc/[0-9]*/status; do
                state= ppid=
                while read -r k v _; do
                  case $k in State:) state=$v ;; PPid:) ppid=$v ;; esac
                done < "$s" 2>/dev/null || continue
                if [ "$state" = Z ] && [ "$ppid" = 1 ]; then
                  echo "PID 1 left an orphan as a zombie: $s" >&2
                  exit 1
                fi
              done
              touch "$out"
            ) &
            exec sleep 2
          '
        '';

        # Nothing in this repository installs from the tap, and the formula is
        # read by brew rather than by anything here, so what a wrong one costs
        # is a reader's install rather than a red branch. This is what stands in
        # for that: the formula is asserted whole, against four checksums a
        # reader can tell apart on sight, so a pair swapped between two targets
        # is a failure here rather than a Mach-O binary offered to a Linux box.
        tapFormulaTest = pkgs.runCommand "tap-formula-test"
          { nativeBuildInputs = [ tapFormula ]; } ''
          set -u

          fail() { echo "FAIL: $1"; printf '%s\n' "$output"; exit 1; }
          output=""

          assets="$NIX_BUILD_TOP/assets"
          mkdir -p "$assets"
          checksum() {
            printf '%s  bdi-%s\n' "$2" "$1" > "$assets/bdi-$1.sha256"
          }

          checksum aarch64-apple-darwin      aaaaaaaa11111111aaaaaaaa11111111aaaaaaaa11111111aaaaaaaa11111111
          checksum x86_64-apple-darwin       bbbbbbbb22222222bbbbbbbb22222222bbbbbbbb22222222bbbbbbbb22222222
          checksum aarch64-unknown-linux-musl cccccccc33333333cccccccc33333333cccccccc33333333cccccccc33333333
          checksum x86_64-unknown-linux-musl dddddddd44444444dddddddd44444444dddddddd44444444dddddddd44444444

          tap-formula 9.9.9 "$assets" > "$NIX_BUILD_TOP/formula.rb" ||
            fail "it refused a complete set of assets:"

          cat > "$NIX_BUILD_TOP/expected.rb" <<'EOF'
          class Bdi < Formula
            desc "${flakeDescription}"
            homepage "https://github.com/CodeForBreakfast/beady-eye"
            license "Apache-2.0"

            on_macos do
              on_arm do
                url "https://github.com/CodeForBreakfast/beady-eye/releases/download/v9.9.9/bdi-aarch64-apple-darwin"
                sha256 "aaaaaaaa11111111aaaaaaaa11111111aaaaaaaa11111111aaaaaaaa11111111"
              end

              on_intel do
                url "https://github.com/CodeForBreakfast/beady-eye/releases/download/v9.9.9/bdi-x86_64-apple-darwin"
                sha256 "bbbbbbbb22222222bbbbbbbb22222222bbbbbbbb22222222bbbbbbbb22222222"
              end
            end

            on_linux do
              on_arm do
                url "https://github.com/CodeForBreakfast/beady-eye/releases/download/v9.9.9/bdi-aarch64-unknown-linux-musl"
                sha256 "cccccccc33333333cccccccc33333333cccccccc33333333cccccccc33333333"
              end

              on_intel do
                url "https://github.com/CodeForBreakfast/beady-eye/releases/download/v9.9.9/bdi-x86_64-unknown-linux-musl"
                sha256 "dddddddd44444444dddddddd44444444dddddddd44444444dddddddd44444444"
              end
            end

            def install
              bin.install Dir["bdi-*"].first => "bdi"
            end

            test do
              assert_match "bdi #{version}", shell_output("#{bin}/bdi --version")
            end
          end
          EOF

          output="$( diff -u "$NIX_BUILD_TOP/expected.rb" "$NIX_BUILD_TOP/formula.rb" 2>&1 )" ||
            fail "the formula is not the one this expects:"

          # An asset that never arrived, and one that arrived truncated. Both
          # have to be refused by name: a formula naming three checksums and one
          # blank is a file brew reads, and the release that wrote it has
          # already announced.
          rm "$assets/bdi-x86_64-apple-darwin.sha256"
          output="$( tap-formula 9.9.9 "$assets" 2>&1 )" && status=0 || status=$?
          [ "$status" = 1 ] || fail "expected exit 1 for a missing checksum, got $status:"
          case "$output" in
            *x86_64-apple-darwin*) ;;
            *) fail "the refusal did not name the target with no checksum:" ;;
          esac

          printf 'not a checksum\n' > "$assets/bdi-x86_64-apple-darwin.sha256"
          output="$( tap-formula 9.9.9 "$assets" 2>&1 )" && status=0 || status=$?
          [ "$status" = 1 ] || fail "expected exit 1 for a malformed checksum, got $status:"
          case "$output" in
            *sha256*) ;;
            *) fail "the refusal did not say what it read instead of a sha256:" ;;
          esac

          # A caller that passes only a version is asking for a formula built
          # from whatever is in the working directory. It is told instead.
          output="$( tap-formula 9.9.9 2>&1 )" && status=0 || status=$?
          [ "$status" = 2 ] || fail "expected exit 2 for a missing argument, got $status:"

          touch $out
        '';

        # A release candidate is cut from main, where Cargo.toml still declares
        # the release before it. The version it is a candidate for is the one
        # the next-release notes open with, and each candidate for that version
        # takes the number after the last one tagged. A number is spent once
        # its tag is pushed, whether or not the run that pushed it went on to
        # publish, so a candidate that failed can be followed by the next.
        #
        # bdi and the Claude Code plugin are two tracks, each with its own
        # notes heading and its own tags, so one's candidates never number
        # the other's.
        nextCandidate = pkgs.writeShellScriptBin "next-candidate" ''
          set -u

          usage() {
            echo "usage: git ls-remote --tags origin | next-candidate <bdi|plugin> <next-release notes>" >&2
            echo >&2
            echo "Prints <version>-rc.<n>: the version the notes open with, and the" >&2
            echo "candidate number after the last one tagged for it." >&2
            exit 2
          }

          [ "$#" -eq 2 ] || usage
          case "$1" in
            bdi) heading=bdi prefix=v ;;
            plugin) heading='beady-eye plugin' prefix=plugin-v ;;
            *) usage ;;
          esac

          notes="$2"
          tags="$(cat)"

          target="$(head -n1 "$notes" 2> /dev/null |
            sed -nE "s/^$heading ([0-9]+\.[0-9]+\.[0-9]+)$/\1/p")"
          if [ -z "$target" ]; then
            echo "$notes does not open with '$heading <version>', so there is no version to cut a candidate for. See RELEASE-NOTES/README.md." >&2
            exit 1
          fi

          pattern="refs/tags/$prefix$(printf '%s' "$target" | sed 's/\./\\./g')"

          if printf '%s\n' "$tags" | grep -qE "$pattern$"; then
            echo "$prefix$target is already released, so it takes no more candidates. $notes names the release after it once the next one begins." >&2
            exit 1
          fi

          last="$(printf '%s\n' "$tags" |
            sed -nE "s|.*$pattern-rc\.([0-9]+)$|\1|p" | sort -n | tail -n1)"

          echo "$target-rc.$(( ''${last:-0} + 1 ))"
        '';

        nextCandidateTest = pkgs.runCommand "next-candidate-test"
          { nativeBuildInputs = [ nextCandidate ]; } ''
          set -u

          of=bdi
          notes="$TMPDIR/next.md"
          printf 'bdi 1.2.0\n\nMinor release, **1.1.0 → 1.2.0**.\n' > "$notes"

          fail() { echo "FAIL: $1"; printf '%s\n' "$output"; exit 1; }

          # What git ls-remote prints, a line per tag. An annotated tag adds a
          # second line for the commit it points at.
          tags() {
            for name in "$@"; do
              printf '%s\trefs/tags/%s\n' aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa "$name"
            done
          }

          takes() {
            want="$1"
            shift
            output="$( tags "$@" | next-candidate "$of" "$notes" 2>&1 )" ||
              fail "it refused tags it should have numbered after: $*"
            [ "$output" = "$want" ] || fail "expected $want from: $*"
          }

          refuses() {
            why="$1"
            reason="$2"
            shift 2
            output="$( tags "$@" | next-candidate "$of" "$notes" 2>&1 )" && status=0 || status=$?
            [ "$status" = 1 ] || fail "expected a refusal (exit 1), got $status: $why"
            case "$output" in
              *"$reason"*) ;;
              *) fail "the refusal did not say why ($reason): $why" ;;
            esac
          }

          takes 1.2.0-rc.1
          takes 1.2.0-rc.1 v1.1.0
          takes 1.2.0-rc.2 v1.1.0 v1.2.0-rc.1

          # Numbered, not sorted as text, and unbothered by the order git
          # lists them in.
          takes 1.2.0-rc.11 v1.2.0-rc.10 v1.2.0-rc.9 v1.2.0-rc.2

          # A peeled annotated tag is the same candidate again, and another
          # version's candidates are not this one's.
          takes 1.2.0-rc.2 v1.2.0-rc.1 'v1.2.0-rc.1^{}' v1.1.0-rc.7 v11.2.0-rc.4 v1.2.00-rc.5

          # The plugin's tags are another track's, however its versions line up.
          takes 1.2.0-rc.2 v1.2.0-rc.1 plugin-v1.2.0-rc.6 plugin-v1.2.0

          refuses "it cut a candidate for a version already released:" \
            "already released" v1.2.0-rc.3 v1.2.0

          : > "$notes"
          refuses "it cut a candidate from empty notes:" "does not open with"

          printf '# bdi 1.2.0\n' > "$notes"
          refuses "it read a version from notes that do not open with one:" "does not open with"

          printf 'beady-eye plugin 1.2.0\n' > "$notes"
          refuses "it read bdi's version from the plugin's notes:" \
            "does not open with 'bdi <version>'"

          rm "$notes"
          refuses "it cut a candidate with no notes file at all:" "does not open with"

          of=plugin
          printf 'beady-eye plugin 1.2.0\n\nMinor release, **1.1.0 → 1.2.0**.\n' > "$notes"

          takes 1.2.0-rc.1 v1.2.0-rc.4 v1.2.0
          takes 1.2.0-rc.3 plugin-v1.1.0 plugin-v1.2.0-rc.2 'plugin-v1.2.0-rc.2^{}' plugin-v1.2.0-rc.1

          refuses "it cut a plugin candidate for a version already released:" \
            "plugin-v1.2.0 is already released" plugin-v1.2.0-rc.3 plugin-v1.2.0

          printf 'bdi 1.2.0\n' > "$notes"
          refuses "it read the plugin's version from bdi's notes:" \
            "does not open with 'beady-eye plugin <version>'"

          output="$( next-candidate < /dev/null 2>&1 )" && status=0 || status=$?
          [ "$status" = 2 ] || fail "expected exit 2 with no argument, got $status:"

          output="$( next-candidate "$notes" < /dev/null 2>&1 )" && status=0 || status=$?
          [ "$status" = 2 ] || fail "expected exit 2 with no track, got $status:"

          output="$( next-candidate herdr "$notes" < /dev/null 2>&1 )" && status=0 || status=$?
          [ "$status" = 2 ] || fail "expected exit 2 for a track that does not exist, got $status:"

          touch $out
        '';

        # A candidate's commit carries its own version, written into every
        # place `nix flake check` holds together for its track. For bdi those
        # are Cargo.toml, Cargo.lock, README's flake pin and herdr-plugin.toml.
        # For the Claude Code plugin they are its plugin.json, its
        # package.json, the server bundled from it and README's marketplace
        # pin. Main never carries it.
        stampVersion = pkgs.writeShellScriptBin "stamp-version" ''
          set -u

          usage() {
            echo "usage: stamp-version <bdi|plugin> <version> [directory]" >&2
            echo >&2
            echo "Writes <version> into every place its track states its version." >&2
            exit 2
          }

          if [ "$#" -lt 2 ] || [ "$#" -gt 3 ]; then
            usage
          fi

          of="$1"
          version="$2"
          cd "''${3:-.}" || exit 1

          # Each file is rewritten whole and then compared, so a file whose
          # shape no longer matches is refused by name rather than left on the
          # version before.
          rewrite() {
            file="$1"
            shift
            "$@" "$file" > "$file.stamped" || exit 1
            if cmp -s "$file" "$file.stamped"; then
              rm "$file.stamped"
              echo "$file no longer states the version where stamp-version looks for it, so $version was not written into it." >&2
              exit 1
            fi
            mv "$file.stamped" "$file"
          }

          case "$of" in
            bdi)
              rewrite Cargo.toml awk -v v="$version" '
                /^\[/ { package = ($0 == "[package]") }
                package && /^version *=/ { $0 = "version = \"" v "\"" }
                { print }
              '

              # Cargo states a package's name and version on consecutive lines.
              rewrite Cargo.lock awk -v v="$version" '
                crate && /^version *=/ { $0 = "version = \"" v "\"" }
                { crate = ($0 == "name = \"beady-eye\"") }
                { print }
              '

              rewrite herdr-plugin.toml awk -v v="$version" '
                /^\[/ { tabled = 1 }
                !tabled && /^version *=/ { $0 = "version = \"" v "\"" }
                { print }
              '

              rewrite README.md sed -E \
                "s|(github:CodeForBreakfast/beady-eye/)v[^\"[:space:]]+|\1v$version|g"
              ;;
            plugin)
              manifests="plugin/.claude-plugin/plugin.json plugin/package.json"
              for manifest in $manifests; do
                cp "$manifest" "$manifest.unstamped"
              done

              # Edited in place rather than through jq, which would reformat
              # each file whole. Only a top-level key sits two spaces in.
              for manifest in $manifests; do
                rewrite "$manifest" sed -E \
                  "s|^(  \"version\": )\"[^\"]*\"|\1\"$version\"|"
              done

              # The server reports the version, so its bundle is built again.
              # A bundle that does not build leaves the manifests as they were,
              # so the same version can be stamped once the cause is fixed.
              if ! ${buildPluginBundle}/bin/build-plugin-bundle plugin; then
                for manifest in $manifests; do
                  mv "$manifest.unstamped" "$manifest"
                done
                exit 1
              fi
              for manifest in $manifests; do
                rm "$manifest.unstamped"
              done

              rewrite README.md sed -E \
                "s|(CodeForBreakfast/beady-eye[@#]plugin-v)[^[:space:]\`\"]+|\1$version|g"
              ;;
            *) usage ;;
          esac
        '';

        # What a stamped tree is held to is what the flake already checks, so
        # those checks are what this runs on one.
        stampVersionTest = pkgs.runCommand "stamp-version-test"
          { nativeBuildInputs = [ stampVersion readmePinsTheVersion pluginDeclaresTheVersion claudePluginVersionsAgree ]; } ''
          set -u

          fail() { echo "FAIL: $1"; printf '%s\n' "$output"; exit 1; }
          output=""

          tree="$TMPDIR/tree"
          mkdir -p "$tree"

          cat > "$tree/Cargo.toml" <<'EOF'
          [package]
          name = "beady-eye"
          version = "1.1.0"

          [dependencies.serde]
          version = "1"
          EOF

          cat > "$tree/Cargo.lock" <<'EOF'
          [[package]]
          name = "anyhow"
          version = "1.1.0"

          [[package]]
          name = "beady-eye"
          version = "1.1.0"
          dependencies = [
           "anyhow",
          ]
          EOF

          cat > "$tree/herdr-plugin.toml" <<'EOF'
          id = "example.beady-eye"
          version = "1.1.0"

          [[panes]]
          id = "eye"
          version = "1.1.0"
          EOF

          cat > "$tree/README.md" <<'EOF'
          $ nix run github:CodeForBreakfast/beady-eye
          inputs.beady-eye.url = "github:CodeForBreakfast/beady-eye/v1.1.0";
          EOF

          output="$( stamp-version bdi 1.2.0-rc.3 "$tree" 2>&1 )" ||
            fail "it refused a tree holding all four places:"

          output="$( readme-pins-the-version "$tree" 2>&1 )" ||
            fail "README's pin does not agree with the stamped Cargo.toml:"
          output="$( plugin-declares-the-version "$tree" 2>&1 )" ||
            fail "herdr-plugin.toml does not agree with the stamped Cargo.toml:"

          output="$( cat "$tree/Cargo.toml" )"
          grep -qx 'version = "1.2.0-rc.3"' "$tree/Cargo.toml" ||
            fail "Cargo.toml does not declare the candidate:"
          grep -qx 'version = "1"' "$tree/Cargo.toml" ||
            fail "a dependency's version was stamped as the crate's:"

          output="$( cat "$tree/Cargo.lock" )"
          [ "$(grep -A1 -x 'name = "beady-eye"' "$tree/Cargo.lock" | tail -n1)" = 'version = "1.2.0-rc.3"' ] ||
            fail "Cargo.lock does not record the candidate for the crate:"
          [ "$(grep -A1 -x 'name = "anyhow"' "$tree/Cargo.lock" | tail -n1)" = 'version = "1.1.0"' ] ||
            fail "another crate in Cargo.lock was stamped:"

          output="$( cat "$tree/herdr-plugin.toml" )"
          [ "$(grep -c 'version = "1.1.0"' "$tree/herdr-plugin.toml")" = 1 ] ||
            fail "a pane's version was stamped as the plugin's:"

          output="$( cat "$tree/README.md" )"
          grep -qx '$ nix run github:CodeForBreakfast/beady-eye' "$tree/README.md" ||
            fail "an unpinned reference was given a pin:"

          # A lock that has lost the crate's entry is refused by name, rather
          # than left declaring the release before.
          printf '[[package]]\nname = "anyhow"\nversion = "1.1.0"\n' > "$tree/Cargo.lock"
          output="$( stamp-version bdi 1.2.0-rc.4 "$tree" 2>&1 )" && status=0 || status=$?
          [ "$status" = 1 ] || fail "expected exit 1 for a lock without the crate, got $status:"
          case "$output" in
            *Cargo.lock*) ;;
            *) fail "the refusal did not name Cargo.lock:" ;;
          esac

          tree="$TMPDIR/plugin-tree"
          mkdir -p "$tree/plugin/.claude-plugin"

          cat > "$tree/plugin/.claude-plugin/plugin.json" <<'EOF'
          {
            "name": "example",
            "version": "1.1.0"
          }
          EOF

          cat > "$tree/plugin/package.json" <<'EOF'
          {
            "name": "@example/server",
            "version": "1.1.0",
            "scripts": {
              "build": "bun build src/main.ts --target node --outfile dist/server.js"
            },
            "dependencies": {
              "example-lib": "1.1.0"
            }
          }
          EOF

          mkdir -p "$tree/plugin/src" "$tree/plugin/dist"
          cat > "$tree/plugin/src/main.ts" <<'EOF'
          import { version } from '../package.json'
          console.log(version)
          EOF
          echo 'console.log("1.1.0")' > "$tree/plugin/dist/server.js"
          install -m 644 ${./plugin/bun.lock} "$tree/plugin/bun.lock"

          cat > "$tree/README.md" <<'EOF'
          inputs.beady-eye.url = "github:CodeForBreakfast/beady-eye/v1.1.0";
          $ claude plugin marketplace add CodeForBreakfast/beady-eye#plugin-v1.1.0
          EOF

          output="$( stamp-version plugin 1.2.0-rc.3 "$tree" 2>&1 )" ||
            fail "it refused a tree holding all of the plugin's places:"

          output="$( claude-plugin-versions-agree "$tree" 2>&1 )" ||
            fail "the plugin's places do not agree once stamped:"

          output="$( cat "$tree/plugin/.claude-plugin/plugin.json" )"
          grep -qF '"version": "1.2.0-rc.3"' "$tree/plugin/.claude-plugin/plugin.json" ||
            fail "plugin.json does not declare the candidate:"

          output="$( cat "$tree/plugin/package.json" )"
          grep -qF '"example-lib": "1.1.0"' "$tree/plugin/package.json" ||
            fail "a dependency's version was stamped as the package's:"

          output="$( cat "$tree/plugin/dist/server.js" )"
          grep -qF '1.2.0-rc.3' "$tree/plugin/dist/server.js" ||
            fail "the bundled server does not report the candidate:"

          output="$( cat "$tree/README.md" )"
          grep -qF 'beady-eye#plugin-v1.2.0-rc.3' "$tree/README.md" ||
            fail "README's marketplace pin does not name the candidate's tag:"
          grep -qF 'github:CodeForBreakfast/beady-eye/v1.1.0' "$tree/README.md" ||
            fail "bdi's flake pin was stamped with the plugin's version:"

          # A server that no longer builds leaves the bundle on the version
          # before, so the stamp is refused rather than reported done.
          printf 'import { missing } from "./nowhere"\nconsole.log(missing)\n' > "$tree/plugin/src/main.ts"
          output="$( stamp-version plugin 1.2.0-rc.4 "$tree" 2>&1 )" && status=0 || status=$?
          [ "$status" = 1 ] || fail "expected exit 1 for a server that does not build, got $status:"
          output="$( claude-plugin-versions-agree "$tree" 2>&1 )" ||
            fail "a refused stamp left the plugin's places disagreeing:"

          # The bundle is built with the dependencies this flake's lock
          # installs, so a tree locking others is refused rather than bundled
          # with the wrong ones.
          printf 'import { version } from "../package.json"\nconsole.log(version)\n' > "$tree/plugin/src/main.ts"
          echo '{}' > "$tree/plugin/bun.lock"
          output="$( stamp-version plugin 1.2.0-rc.4 "$tree" 2>&1 )" && status=0 || status=$?
          [ "$status" = 1 ] || fail "expected exit 1 for a tree locking other dependencies, got $status:"
          case "$output" in
            *plugin/bun.lock*) ;;
            *) fail "the refusal did not name plugin/bun.lock:" ;;
          esac

          # Once the cause is fixed, the same version stamps at once.
          install -m 644 ${./plugin/bun.lock} "$tree/plugin/bun.lock"
          output="$( stamp-version plugin 1.2.0-rc.4 "$tree" 2>&1 )" ||
            fail "a retry of the refused version was itself refused:"

          output="$( stamp-version 2>&1 )" && status=0 || status=$?
          [ "$status" = 2 ] || fail "expected exit 2 with no argument, got $status:"

          output="$( stamp-version 1.2.0-rc.3 "$tree" 2>&1 )" && status=0 || status=$?
          [ "$status" = 2 ] || fail "expected exit 2 with no track, got $status:"

          touch $out
        '';

        # What a release does follows from its version alone, so a repair
        # dispatched on a candidate's tag does what the candidate's own run
        # did. A candidate announces the next-release notes and leaves the tap
        # alone, because the tap serves whatever was last written into it to
        # everyone who runs `brew install`. A version that is neither shape is
        # refused, so it cannot reach the tap as a release.
        #
        # The plugin's track has no tap. Its counterpart is npm's `latest`
        # dist-tag, which npm installs when nothing names a version, so a
        # candidate publishes under `next` and leaves `latest` alone.
        releasePlan = pkgs.writeShellScriptBin "release-plan" ''
          set -u

          usage() {
            echo "usage: release-plan <bdi|plugin> <version>" >&2
            echo >&2
            echo "Prints candidate= and notes= lines for GITHUB_OUTPUT, then tap= for" >&2
            echo "bdi or npm_tag= for the plugin." >&2
            exit 2
          }

          [ "$#" -eq 2 ] || usage
          case "$1" in
            bdi) notes=RELEASE-NOTES ;;
            plugin) notes=RELEASE-NOTES/plugin ;;
            *) usage ;;
          esac

          of="$1"
          version="$2"

          if printf '%s' "$version" | grep -qxE '[0-9]+\.[0-9]+\.[0-9]+'; then
            candidate=false
            notes="$notes/$version.md"
          elif printf '%s' "$version" | grep -qxE '[0-9]+\.[0-9]+\.[0-9]+-rc\.[0-9]+'; then
            candidate=true
            notes="$notes/next.md"
          else
            echo "$version is neither a release nor a release candidate, so this does not know what to publish it as." >&2
            exit 1
          fi

          printf 'candidate=%s\nnotes=%s\n' "$candidate" "$notes"
          case "$of" in
            bdi)
              [ "$candidate" = true ] && tap=false || tap=true
              echo "tap=$tap"
              ;;
            plugin)
              [ "$candidate" = true ] && npm_tag=next || npm_tag=latest
              echo "npm_tag=$npm_tag"
              ;;
          esac
        '';

        releasePlanTest = pkgs.runCommand "release-plan-test"
          { nativeBuildInputs = [ releasePlan ]; } ''
          set -u

          fail() { echo "FAIL: $1"; printf '%s\n' "$output"; exit 1; }

          plans() {
            want="$(printf '%s\n' "$3" "$4" "$5")"
            output="$( release-plan "$1" "$2" 2>&1 )" || fail "it refused $1 $2:"
            [ "$output" = "$want" ] || fail "the plan for $1 $2 is not the one this expects:"
          }

          plans bdi 1.2.0 candidate=false notes=RELEASE-NOTES/1.2.0.md tap=true
          plans bdi 1.2.0-rc.3 candidate=true notes=RELEASE-NOTES/next.md tap=false

          plans plugin 1.2.0 candidate=false notes=RELEASE-NOTES/plugin/1.2.0.md npm_tag=latest
          plans plugin 1.2.0-rc.3 candidate=true notes=RELEASE-NOTES/plugin/next.md npm_tag=next

          for of in bdi plugin; do
            for version in 1.2.0-beta.1 1.2.0-rc 1.2 v1.2.0 ""; do
              output="$( release-plan "$of" "$version" 2>&1 )" && status=0 || status=$?
              [ "$status" = 1 ] || fail "expected a refusal of $of '$version', got $status:"
            done
          done

          output="$( release-plan 1.2.0 2>&1 )" && status=0 || status=$?
          [ "$status" = 2 ] || fail "expected exit 2 with no track, got $status:"

          output="$( release-plan herdr 1.2.0 2>&1 )" && status=0 || status=$?
          [ "$status" = 2 ] || fail "expected exit 2 for a track that does not exist, got $status:"

          touch $out
        '';

        # Everything needed to build, test and lint the crate.
        # The Claude Code plugin's TypeScript workspace. Bun and Biome come
        # from nixpkgs, at the versions commy pins, because their npm
        # packages carry a binary per platform and a fixed-output hash cannot
        # be one value on all four systems. For the same reason bun leaves out
        # optional packages, which is where a dependency keeps its native
        # builds. What bun installs is only the plugin's pure JavaScript, so
        # the one hash holds everywhere.
        pluginSource = sourceOf [ ./plugin ];

        # A fixed-output store path is named by its name and output hash
        # alone. With the lock left out of the name, a lock moved under a stale
        # hash asks for the old path, which a cache hands back without a build.
        pluginModules = pkgs.stdenvNoCC.mkDerivation {
          name = "beady-eye-plugin-modules-${builtins.hashFile "sha256" ./plugin/bun.lock}";
          src = sourceOf [ ./plugin/package.json ./plugin/bun.lock ];
          nativeBuildInputs = [ pkgs.bun ];
          buildPhase = ''
            export HOME=$TMPDIR
            cd plugin
            bun install --frozen-lockfile --no-progress --omit=optional
          '';
          # A package finds its own dependencies by walking up to a directory
          # named node_modules, so the store path keeps that directory whole.
          installPhase = "mkdir $out && cp -r node_modules $out";
          dontFixup = true;
          outputHashMode = "recursive";
          outputHashAlgo = "sha256";
          outputHash = "sha256-Pz51dH6qGr49laJtwHoIMNRs+LqNtiI1yDJsVVZGCt0=";
        };

        # Writes plugin/dist/server.js, the bundle the plugin starts its server
        # from, as `bun run build` in a checkout does. bun names each module in
        # the bundle by its real path from where it builds, so node_modules is
        # copied in rather than linked, which would write store paths into it.
        buildPluginBundle = pkgs.writeShellScriptBin "build-plugin-bundle" ''
          set -eu

          plugin="$(cd "$1" && pwd)"
          cmp -s "$plugin/bun.lock" ${./plugin/bun.lock} || {
            echo "plugin/bun.lock is not the lock this flake installs, so its bundle would carry other dependencies." >&2
            exit 1
          }
          work="$(mktemp -d)"
          trap 'rm -rf "$work"' EXIT

          for entry in "$plugin"/* "$plugin"/.[!.]*; do
            [ -e "$entry" ] || continue
            case "''${entry##*/}" in
              node_modules | dist) ;;
              *) cp -r "$entry" "$work/" ;;
            esac
          done
          cp -r ${pluginModules}/node_modules "$work/node_modules"
          chmod -R u+w "$work"

          (cd "$work" && HOME="$work" PATH="${pkgs.bun}/bin:$PATH" bun run build) >&2
          mkdir -p "$plugin/dist"
          cp "$work/dist/server.js" "$plugin/dist/server.js"
        '';

        # `web/`, the workspace that bundles A2UI's Lit renderer into the
        # script `bdi web` serves to draw a bead's A2UI surface. Its modules
        # are fixed-output for the reasons the plugin's are, and named by the
        # lock for the same reason. Scripts stay off, so installing runs none
        # of the packages' code.
        webModules = pkgs.stdenvNoCC.mkDerivation {
          name = "beady-eye-web-modules-${builtins.hashFile "sha256" ./web/bun.lock}";
          src = sourceOf [ ./web/package.json ./web/bun.lock ];
          nativeBuildInputs = [ pkgs.bun ];
          buildPhase = ''
            export HOME=$TMPDIR
            cd web
            bun install --frozen-lockfile --no-progress --omit=optional --ignore-scripts
          '';
          installPhase = "mkdir $out && cp -r node_modules $out";
          dontFixup = true;
          outputHashMode = "recursive";
          outputHashAlgo = "sha256";
          outputHash = "sha256-VyzGgiwrO4+Vu+PH6eIQSI4ZZNbNI0snqPT8qft1d44=";
        };

        # Writes src/view/draw/html/surface.js, the script `bdi web` serves,
        # as `bun run build` in web/ does, into the tree whose root it is
        # given. The crate carries the script, so installing bdi needs no
        # JavaScript toolchain.
        buildSurfaceScript = pkgs.writeShellScriptBin "build-surface-script" ''
          set -eu

          tree="$(cd "$1" && pwd)"
          cmp -s "$tree/web/bun.lock" ${./web/bun.lock} || {
            echo "web/bun.lock is not the lock this flake installs, so its script would carry other dependencies." >&2
            exit 1
          }
          work="$(mktemp -d)"
          trap 'rm -rf "$work"' EXIT

          mkdir -p "$work/web" "$work/src/view/draw/html"
          cp -r "$tree/web/package.json" "$tree/web/bun.lock" "$tree/web/build.js" "$tree/web/src" "$work/web/"
          cp -r ${webModules}/node_modules "$work/web/node_modules"
          chmod -R u+w "$work"

          (cd "$work/web" && HOME="$work" PATH="${pkgs.bun}/bin:$PATH" bun run build) >&2
          cp "$work/src/view/draw/html/surface.js" "$tree/src/view/draw/html/surface.js"
        '';

        # Writes a fixed-output hash into flake.nix: the first `outputHash`
        # inside the block that opens with the attribute, and none outside
        # it, so a lock that moves under one module set moves that set's
        # hash alone.
        setOutputHash = pkgs.writeShellScriptBin "set-output-hash" ''
          set -eu

          if [ $# -ne 3 ]; then
            echo "usage: set-output-hash <flake.nix> <attribute> <sha256 hash in SRI form>" >&2
            exit 2
          fi
          file="$1"
          attribute="$2"
          hash="$3"

          if ! [[ "$hash" =~ ^sha256-[A-Za-z0-9+/]{43}=$ ]]; then
            echo "set-output-hash: '$hash' is not a sha256 hash in SRI form." >&2
            exit 2
          fi

          written="$(mktemp)"
          trap 'rm -f "$written"' EXIT
          awk -v attribute="$attribute" -v hash="$hash" '
            block && $0 == closing { block = 0 }
            block && !set && /^ *outputHash = "[^"]*";$/ {
              sub(/"[^"]*"/, "\"" hash "\"")
              set = 1
            }
            !opened && $0 ~ ("^ *" attribute " = ") {
              opened = block = 1
              match($0, /^ */)
              closing = substr($0, 1, RLENGTH) "};"
            }
            { print }
            END { exit !set }
          ' "$file" > "$written" || {
            echo "set-output-hash: $file has no block for $attribute holding an outputHash." >&2
            exit 1
          }
          cat "$written" > "$file"
        '';

        setOutputHashTest = pkgs.runCommand "set-output-hash-test"
          { nativeBuildInputs = [ setOutputHash ]; } ''
          set -u

          old=sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
          other=sha256-BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=
          new=sha256-EFUdrtf6Rn0LWIJufrmg8q99aT3jGfLvd1//zaJEufY=

          fail() { echo "FAIL: $1"; echo "$output"; cat flake.nix; exit 1; }

          flake() {
            cat > flake.nix <<EOF
          firstModules = mkDerivation {
            name = "first";
            outputHash = "$old";
          };
          emptyModules = mkDerivation {
            name = "empty";
          };
          secondModules = mkDerivation {
            outputHash = "$other";
          };
          EOF
          }

          sets() {
            output="$( set-output-hash flake.nix "$1" "$2" 2>&1 )" && status=0 || status=$?
            [ "$status" = 0 ] || fail "it refused to set $1's hash:"
          }

          refuses() {
            cp flake.nix before
            output="$( set-output-hash flake.nix "$1" "$2" 2>&1 )" && status=0 || status=$?
            [ "$status" = "$3" ] || fail "expected exit $3 setting $1 to '$2', got $status:"
            cmp -s before flake.nix || fail "a refusal still wrote flake.nix:"
          }

          flake
          sets firstModules "$new"
          grep -qxF "  outputHash = \"$new\";" flake.nix || fail "the first set's hash did not move:"
          grep -qxF "  outputHash = \"$other\";" flake.nix || fail "the second set's hash moved too:"
          grep -qF "$old" flake.nix && fail "the old hash is still in flake.nix:"
          [ "$(grep -c . flake.nix)" = 10 ] || fail "lines other than the hash changed:"

          # The second block follows one with no hash of its own. Looking past
          # that block's end would set the second's hash under the first's name.
          flake
          refuses emptyModules "$new" 1
          case "$output" in *emptyModules*) ;; *) fail "the refusal did not name the attribute:" ;; esac

          flake
          refuses missingModules "$new" 1

          # Whatever is given is written into a Nix file, so only a hash's
          # shape gets there.
          flake
          refuses firstModules 'sha256-x"; builder = "evil' 2
          refuses firstModules "$old $new" 2
          refuses firstModules "sha512-$new" 2
          refuses firstModules "$new
          $new" 2

          touch $out
        '';

        # Brings every file a lock builds up to that lock, in the checkout
        # whose root it is given: each module set's hash, then the plugin's
        # bundle and the surface script built from those modules. A set whose
        # lock has not moved builds under its old hash, because the lock is
        # in its name. One whose lock has moved fails on its hash, and nix
        # says what the hash should be.
        rebuildLockArtefacts = pkgs.writeShellScriptBin "rebuild-lock-artefacts" ''
          set -eu

          tree="$(cd "''${1:-.}" && pwd)"

          # <package> <attribute that defines it in flake.nix>
          move_hash() {
            if output="$(nix build --no-link "$tree#$1" 2>&1)"; then
              return
            fi
            got="$(printf '%s\n' "$output" | sed -n 's/^ *got: *\(sha256-[^ ]*\)$/\1/p')"
            if [ -z "$got" ]; then
              printf '%s\n' "$output" >&2
              echo "rebuild-lock-artefacts: $1 did not build, and not because of its hash." >&2
              exit 1
            fi
            ${setOutputHash}/bin/set-output-hash "$tree/flake.nix" "$2" "$got"
            echo "$2's hash is now $got." >&2
            nix build --no-link "$tree#$1"
          }

          move_hash plugin-modules pluginModules
          move_hash web-modules webModules
          nix run "$tree#build-plugin-bundle" -- "$tree/plugin"
          nix run "$tree#build-surface-script" -- "$tree"
        '';

        # nix here is a stand-in that answers as nix does: a module set builds
        # only under the hash its lock installs to, and says that hash when it
        # does not.
        rebuildLockArtefactsTest = pkgs.runCommand "rebuild-lock-artefacts-test"
          { nativeBuildInputs = [ rebuildLockArtefacts ]; } ''
          set -u

          old=sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
          web=sha256-BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=
          installs=sha256-EFUdrtf6Rn0LWIJufrmg8q99aT3jGfLvd1//zaJEufY=

          tree="$TMPDIR/tree"
          calls="$TMPDIR/calls"
          mkdir -p "$TMPDIR/bin" "$tree"

          cat > "$TMPDIR/bin/nix" <<'EOF'
          #!${pkgs.runtimeShell}
          echo "$*" >> "$CALLS"
          [ "$1" = build ] || exit 0
          ref="$3"
          if [ -n "''${UNREACHABLE:-}" ]; then
            echo "error: unable to download 'https://registry.npmjs.org/a-package': Could not resolve host" >&2
            exit 1
          fi
          case "$ref" in
            *#plugin-modules) attribute=pluginModules; wanted="$INSTALLS" ;;
            *#web-modules) attribute=webModules; wanted="$WEB" ;;
          esac
          specified="$(sed -n "/^ *$attribute = /,/^ *};/s/^ *outputHash = \"\(.*\)\";$/\1/p" "''${ref%#*}/flake.nix")"
          [ "$specified" = "$wanted" ] && exit 0
          echo "error: hash mismatch in fixed-output derivation '/nix/store/aaaa-$attribute.drv':" >&2
          echo "         specified: $specified" >&2
          echo "            got:    $wanted" >&2
          exit 1
          EOF
          chmod +x "$TMPDIR/bin/nix"
          export PATH="$TMPDIR/bin:$PATH" CALLS="$calls" INSTALLS="$installs" WEB="$web"

          flake() {
            cat > "$tree/flake.nix" <<EOF
                  pluginModules = pkgs.stdenvNoCC.mkDerivation {
                    outputHash = "$1";
                  };
                  webModules = pkgs.stdenvNoCC.mkDerivation {
                    outputHash = "$2";
                  };
          EOF
            : > "$calls"
          }

          fail() { echo "FAIL: $1"; echo "$output"; cat "$tree/flake.nix"; cat "$calls"; exit 1; }

          rebuilds() {
            output="$( rebuild-lock-artefacts "$tree" 2>&1 )" && status=0 || status=$?
            [ "$status" = 0 ] || fail "it failed on a tree whose locks build:"
            grep -qxF "run $tree#build-plugin-bundle -- $tree/plugin" "$calls" ||
              fail "it did not rebuild the plugin's bundle in the tree:"
            grep -qxF "run $tree#build-surface-script -- $tree" "$calls" ||
              fail "it did not rebuild the surface script in the tree:"
          }

          flake "$old" "$web"
          rebuilds
          grep -qF "outputHash = \"$installs\";" "$tree/flake.nix" ||
            fail "the plugin's modules did not move to the hash nix reported:"
          grep -qF "outputHash = \"$web\";" "$tree/flake.nix" ||
            fail "the web modules' hash moved though their lock did not:"
          [ "$(grep -c '^build ' "$calls")" = 3 ] ||
            fail "it did not build the moved set again under its new hash:"

          flake "$installs" "$old"
          rebuilds
          grep -qF "outputHash = \"$web\";" "$tree/flake.nix" ||
            fail "the web modules did not move to the hash nix reported:"
          grep -qF "outputHash = \"$installs\";" "$tree/flake.nix" ||
            fail "the plugin's modules' hash moved though their lock did not:"

          flake "$installs" "$web"
          cp "$tree/flake.nix" "$TMPDIR/before"
          rebuilds
          cmp -s "$TMPDIR/before" "$tree/flake.nix" || fail "it moved a hash no lock moved:"

          # A failure that is not the hash's gives nix's own words, and the
          # bundles are not rebuilt from modules that never arrived.
          flake "$old" "$web"
          cp "$tree/flake.nix" "$TMPDIR/before"
          output="$( UNREACHABLE=1 rebuild-lock-artefacts "$tree" 2>&1 )" && status=0 || status=$?
          [ "$status" = 1 ] || fail "expected exit 1 when the modules cannot be fetched, got $status:"
          case "$output" in *"Could not resolve host"*) ;; *) fail "it did not pass on what nix said:" ;; esac
          cmp -s "$TMPDIR/before" "$tree/flake.nix" || fail "it moved a hash when nix reported none:"
          grep -q '^run ' "$calls" && fail "it rebuilt the bundles without their modules:"

          touch $out
        '';

        # commy type-checks with Effect's build of tsc, which adds the Effect
        # language service's diagnostics to the compiler's own. Its npm
        # package ships one per platform, so each system fetches its own.
        # Renovate moves each package's version and hash as a pair, by matching
        # these three lines in this order.
        effectTscPackages = {
          x86_64-linux = {
            package = "@effect/tsgo-linux-x64";
            version = "0.80.0";
            hash = "sha512-lTh06tQHK9COeS8RmDa+Jn5aOdVJQqDDo/GrLkpfcFgcyU2U2D407vepJyLOGXtwFw70LDAK8mdJ36bLHLpKBg==";
          };
          aarch64-linux = {
            package = "@effect/tsgo-linux-arm64";
            version = "0.80.0";
            hash = "sha512-ii3pDdGxDJT9e06sD/VJ90Kzlr9yZD71LGX7x9AlxpUQSfrpfHNtKUw0TRqlx1wI7dwyUJH0MhqzeAbRF8jGRw==";
          };
          aarch64-darwin = {
            package = "@effect/tsgo-darwin-arm64";
            version = "0.80.0";
            hash = "sha512-lMd3ZhtsMOOQ01pn9Nn1Sjzf0muKYaMK49oS3AivjMuuGII3KcMjH6TGDTKw7989ebbTXhZQXhKHBoRmpucajQ==";
          };
        };

        # Each tarball holds a tsc for several releases of TypeScript, and a
        # newer tarball can drop this one.
        effectTscPath = "artifacts/typescript/7.0.2/tsc";

        fetchEffectTsc = { package, version, hash }: pkgs.fetchurl {
          url = "https://registry.npmjs.org/${package}/-/${baseNameOf package}-${version}.tgz";
          inherit hash;
        };

        effectTsc =
          let
            package = effectTscPackages.${system};
          in
          pkgs.stdenvNoCC.mkDerivation {
            pname = "effect-tsc";
            inherit (package) version;
            src = fetchEffectTsc package;
            # tsc looks for TypeScript's lib.*.d.ts files beside its own binary.
            installPhase = ''
              mkdir -p $out/bin $out/lib
              cp -r ${dirOf effectTscPath} $out/lib/typescript
              chmod 755 $out/lib/typescript/tsc
              ln -s ../lib/typescript/tsc $out/bin/tsc
            '';
            dontFixup = true;
          };

        # A build fetches only its own system's package, so a hash gone stale
        # for another system would pass CI and fail on that system.
        effectTscPackagesAgree = pkgs.runCommand "effect-tsc-packages-agree" { } ''
          versions="${pkgs.lib.concatStringsSep " " (pkgs.lib.unique
            (pkgs.lib.mapAttrsToList (_: package: package.version) effectTscPackages))}"
          case "$versions" in
            *" "*)
              echo "effectTscPackages names more than one version: $versions"
              exit 1
              ;;
          esac
          ${pkgs.lib.concatMapStrings (package: ''
            tar -tzf ${fetchEffectTsc package} package/${effectTscPath} || {
              echo "${package.package} ${package.version} holds no ${effectTscPath}."
              echo "Point effectTscPath in flake.nix at a tsc every package holds."
              exit 1
            }
          '') (builtins.attrValues effectTscPackages)}
          touch $out
        '';

        pluginTools = [ pkgs.bun pkgs.biome effectTsc pkgs.nodejs pkgs.ps ];

        pluginCheck = name: tools: command:
          pkgs.runCommand "beady-eye-plugin-${name}" { nativeBuildInputs = tools; } ''
            cp -r ${pluginSource}/plugin work
            chmod -R u+w work
            cd work
            ln -s ${pluginModules}/node_modules node_modules
            ${command}
            touch $out
          '';

        # The browser the tests run the web view's page script in. It comes
        # from this flake's nixpkgs and so moves with each bump of that pin,
        # from the binary cache. Linux only, where CI runs.
        browser = pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [ pkgs.chromium ];

        # The sandbox has no fonts, and Chromium stops when it can lay out
        # no text.
        browserFonts = pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; };

        rustTools = [
          pkgs.git
          pkgs.cargo
          pkgs.rustc
          pkgs.rustfmt
          pkgs.clippy
          pkgs.rust-analyzer
          pkgs.jq
          boundTheToolsOwnName
          pkgs.watchexec
          rerunBdiOnChange
          checkBeforePush
          readCiVerdict
          conventionalSubject
          tapFormula
          mutationTestThisChange
        ];

        # A check runs against the same source and the same vendored crates as
        # the build, so the two cannot drift apart. It starts from `artifacts`,
        # the dependency build for the profile its command runs at, or from
        # `null` where it compiles nothing — so `cargo fmt` can say a file is
        # misformatted without waiting on a dependency build to say it.
        checkOf = name: artifacts: tools: command:
          beady-eye.overrideAttrs (build: {
            pname = "${build.pname}-${name}";
            cargoArtifacts = artifacts;
            nativeBuildInputs = build.nativeBuildInputs ++ tools;
            buildPhase = ''
              set -o pipefail
              { ${command}
              } 2>&1 | tee "$NIX_BUILD_TOP/check.log"
            '' + pkgs.lib.optionalString (artifacts != null) ''

              # Inheriting a dependency build and then compiling it again is how
              # this arrangement fails: cargo says nothing, the check still
              # passes, and the minutes it was meant to save are gone. Reading
              # the build back is what makes that a failure rather than a
              # slower green.
              rebuilt="$(grep -E '^ +(Compiling|Checking) ' "$NIX_BUILD_TOP/check.log" |
                grep -vE '^ +(Compiling|Checking) ${common.pname} v' || true)"
              if [ -n "$rebuilt" ]; then
                echo "This check compiled dependencies it was handed already built:"
                printf '%s\n' "$rebuilt"
                echo
                echo "A dependency build is only reused at the cargo profile it was"
                echo "built at, so the command above and the artifacts it inherits"
                echo "have to agree on one. See artifactsFor."
                exit 1
              fi
            '';
            doCheck = false;
            installPhase = "touch $out";
            dontFixup = true;
          });
      in
      {
        devShells.default = pkgs.mkShell {
          buildInputs = rustTools ++ pluginTools ++ browser;

          shellHook = ''
            # The banner is diagnostic, so it goes where nix puts its own
            # diagnostics. On stdout it corrupts every `nix develop -c … --json`
            # a caller pipes into a parser.
            echo "👁  beady-eye Development Shell" >&2
          '';
        };

        # The default shell plus everything that points the caller's own bd at
        # a tracker. Entering this shell is opt-in: select it locally with an
        # untracked `.envrc.local` containing `devshell=maintainer`.
        devShells.maintainer = pkgs.mkShell {
          buildInputs = rustTools ++ pluginTools ++ browser;

          shellHook = ''
            # Neither the tracker's coordinates nor its password are checked
            # in any more, so a worktree has none of its own to find. Both live
            # in the main checkout; resolve it once and read both from there.
            main_checkout="$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")"

            # Point every worktree at the one .beads/ — the same thing bd's own
            # worktree support does with a redirect file — rather than let each
            # keep a copy that can drift. Setting this at all is also what
            # stops a bare bd from inheriting another project's BEADS_DIR.
            export BEADS_DIR="$main_checkout/.beads"

            # Disable bd's smart remote-migrate gate, the one verdict that can
            # migrate a shared server as a side effect of opening it. The
            # tracker's server is migrated on purpose, by `bd migrate schema`,
            # which works with the gate off, and never on open.
            export BD_SMART_GATE=0

            echo "👁  beady-eye maintainer shell" >&2
            # Print where bd resolved from, not just what it claims to be — a
            # version alone cannot distinguish one build from another.
            if command -v bd >/dev/null; then
              echo "beads: $(bd --version) ($(command -v bd))" >&2
            else
              echo "⚠️  no bd on PATH — install beads to reach the tracker" >&2
            fi

            if [ -f "$main_checkout/.env.local" ]; then
              set -a
              source "$main_checkout/.env.local"
              set +a
              echo "✅ Loaded environment from .env.local" >&2
            else
              echo "⚠️  no .env.local — bd cannot authenticate to the tracker" >&2
            fi
          '';
        };

        packages = {
          default = beady-eye;
          beady-eye = beady-eye;
          beady-eye-deps = artifacts.release;
          beady-eye-dev-deps = artifacts.dev;
          await-ci-verdict = awaitCiVerdict;
          conventional-subject = conventionalSubject;
          next-candidate = nextCandidate;
          pin-bdi = pinBdi;
          release-plan = releasePlan;
          stamp-version = stampVersion;
          tap-formula = tapFormula;
          unbuilt-checks = unbuiltChecks;

          # rebuild-lock-artefacts builds and runs these by name from the
          # tree it is given, so each reads that tree's flake.nix after the
          # hash in it has moved.
          plugin-modules = pluginModules;
          web-modules = webModules;
          build-plugin-bundle = buildPluginBundle;
          build-surface-script = buildSurfaceScript;
          rebuild-lock-artefacts = rebuildLockArtefacts;
        } // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux { inherit image; };

        # `nix run github:CodeForBreakfast/beady-eye#web-demo -- --help` says
        # what it does and how long one cycle runs.
        apps.web-demo = {
          type = "app";
          program = "${webDemo}/bin/web-demo";
          meta.description = "bdi web over invented beads that move on a fixed cycle";
        };

        # `nix flake check` is the whole of CI. Anything CI should run belongs
        # here, not in the workflow that calls it.
        checks = {
          await-ci-verdict-test = awaitCiVerdictTest;
          build = beady-eye;

          # A source of its own for the same reason readme-pin has one.
          claude-plugin-version = pkgs.runCommand "claude-plugin-version"
            { nativeBuildInputs = [ claudePluginVersionsAgree ]; } ''
            claude-plugin-versions-agree ${sourceOf [
              ./plugin/.claude-plugin/plugin.json
              ./plugin/package.json
              ./README.md
            ]}
            touch $out
          '';
          claude-plugin-version-test = claudePluginVersionsAgreeTest;
          check-before-push = checkBeforePushTest;
          clippy = checkOf "clippy" artifacts.dev [ pkgs.clippy ] "cargo clippy --all-targets -- -D warnings";
          conventional-subject-test = conventionalSubjectTest;

          # A second invocation rather than a flag on the one above, because
          # `--all-targets` is what defeats it: building the test targets pulls
          # in the dev-dependencies, which turns `testing` on, which makes the
          # library's modules `pub` again and switches `dead_code` off. Only a
          # build without them sees the narrow surface. See src/lib.rs.
          dead-code = checkOf "dead-code" artifacts.dev [ pkgs.clippy ] "cargo clippy -- -D warnings";
          documentation-is-not-source = documentationIsNotSource;
          effect-tsc-packages-agree = effectTscPackagesAgree;
          fmt = checkOf "fmt" null [ pkgs.rustfmt ] "cargo fmt --check";
          limit-the-job-exceeded-test = limitTheJobExceededTest;

          # The maintainer shell is for a real tracker, so its bd is the
          # caller's. One of its own would come first on PATH and hide that.
          maintainer-shell-ships-no-bd = pkgs.runCommand "maintainer-shell-ships-no-bd"
            {
              nativeBuildInputs = with self.devShells.${system}.maintainer;
                nativeBuildInputs ++ buildInputs;
            } ''
            if command -v bd; then
              echo "the maintainer shell puts a bd of its own on PATH"
              exit 1
            fi
            touch $out
          '';
          pick-run-per-workflow-test = pickRunPerWorkflowTest;
          module-concerns = checkOf "module-concerns" null [ modulesStateTheirConcern ]
            "modules-state-their-concern";
          module-concerns-test = modulesStateTheirConcernTest;
          palette = checkOf "palette" null [ coloursComeFromThePalette ]
            "colours-come-from-the-palette";
          palette-test = coloursComeFromThePaletteTest;

          # A marketplace installs the plugin from its tag, so the bundle its
          # server starts from is committed, and has to be what its source and
          # lock build.
          plugin-bundle = pkgs.runCommand "beady-eye-plugin-bundle" { } ''
            cp -r ${pluginSource}/plugin plugin
            chmod -R u+w plugin
            ${buildPluginBundle}/bin/build-plugin-bundle plugin
            cmp -s plugin/dist/server.js ${pluginSource}/plugin/dist/server.js || {
              echo "plugin/dist/server.js is not what the plugin's source and lock build."
              echo "Run 'bun run build' in plugin/ and commit the bundle it writes."
              exit 1
            }
            touch $out
          '';
          # The script `bdi web` serves is committed, so a crate installed
          # from crates.io carries it, and has to be what web/'s source and
          # lock build.
          surface-script = pkgs.runCommand "beady-eye-surface-script" { } ''
            cp -r ${sourceOf [ ./web ./src/view/draw/html/surface.js ]} tree
            chmod -R u+w tree
            ${buildSurfaceScript}/bin/build-surface-script tree
            cmp -s tree/src/view/draw/html/surface.js ${./src/view/draw/html/surface.js} || {
              echo "src/view/draw/html/surface.js is not what web/'s source and lock build."
              echo "Run 'bun install --frozen-lockfile --ignore-scripts' and 'bun run build' in web/, and commit the script it writes."
              exit 1
            }
            touch $out
          '';
          plugin-lint = pluginCheck "lint" pluginTools "biome check .";
          plugin-test = pluginCheck "test" pluginTools "bun test";
          plugin-typecheck = pluginCheck "typecheck" pluginTools "tsc --noEmit -p .";

          # A source of its own for the same reason readme-pin has one.
          plugin-version = pkgs.runCommand "plugin-version"
            { nativeBuildInputs = [ pluginDeclaresTheVersion ]; } ''
            plugin-declares-the-version ${sourceOf [ ./herdr-plugin.toml ./Cargo.toml ]}
            touch $out
          '';
          plugin-version-test = pluginDeclaresTheVersionTest;
          herdr-fetch-test = herdrFetchTest;
          pin-bdi-test = pinBdiTest;
          rebuild-lock-artefacts-test = rebuildLockArtefactsTest;
          set-output-hash-test = setOutputHashTest;

          # A source of its own, holding the two files this reads. It cannot be
          # a `checkOf` entry the way the scans above are: those are built from
          # `source`, which carries no documentation and
          # `documentation-is-not-source` is what keeps it that way.
          readme-pin = pkgs.runCommand "readme-pin"
            { nativeBuildInputs = [ readmePinsTheVersion ]; } ''
            readme-pins-the-version ${sourceOf [ ./README.md ./Cargo.toml ]}
            touch $out
          '';
          readme-pin-test = readmePinsTheVersionTest;

          # A source of its own for the same reason readme-pin has one: these
          # files are documentation, and `source` carries none.
          release-notes-wrap = pkgs.runCommand "release-notes-wrap"
            { nativeBuildInputs = [ releaseNotesAreUnwrapped ]; } ''
            release-notes-are-unwrapped ${sourceOf [ ./RELEASE-NOTES ]}
            touch $out
          '';
          release-notes-wrap-test = releaseNotesAreUnwrappedTest;

          refuse-a-run-that-scored-nothing-test = refuseARunThatScoredNothingTest;
          bound-the-tools-own-name-test = boundTheToolsOwnNameTest;
          scope-to-the-change-test = scopeToTheChangeTest;
          name-the-runs-directory-test = nameTheRunsDirectoryTest;
          next-candidate-test = nextCandidateTest;
          release-plan-test = releasePlanTest;
          bound-the-machine-test = boundTheMachineTest;
          screen-walks = checkOf "screen-walks" null [ screenWalksAreBounded ]
            "screen-walks-are-bounded";
          screen-walks-test = screenWalksAreBoundedTest;
          stamp-version-test = stampVersionTest;
          tap-formula-test = tapFormulaTest;

          # At the dev profile, where compiling the tests costs a fraction of
          # what it does at release and running them costs about the same.
          #
          # tests/no_config.rs runs the binary as a fresh machine would, and
          # bdi asks bd where the tracker is. The worktree-listing test builds
          # a repository and adds a worktree to it, so git has to be here too.
          # One test runs a `jq` filter README documents, and one runs the web
          # view's page script in a browser.
          #
          # cargo test runs one test binary at a time, so the run costs the sum
          # of every binary. nextest runs every test of every binary at once,
          # and costs about the slowest. It runs no doctests, so cargo still
          # does.
          #
          # The tests run under a TMPDIR longer than any socket's path may be,
          # so a test that binds a socket under `std::env::temp_dir()` fails
          # here. The sandbox's own TMPDIR is short and would hide it.
          #
          # The tests that do bind one put it in /tmp. Linux's sandbox gives
          # /tmp to a user the build cannot see, so `bdi` will not trust it with
          # a socket, and there the sockets go in the build's own directory.
          test = checkOf "test" artifacts.dev
            ([ bd pkgs.git pkgs.jq pkgs.cargo-nextest ] ++ browser)
            (pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
              export BDI_TEST_SOCKET_DIR="$TMPDIR/sockets"
              export FONTCONFIG_FILE=${browserFonts}
            '' + ''
              export TMPDIR="$TMPDIR/a-temporary-directory-named-at-such-length-that-no-unix-socket-path-fits-under-it-on-linux-or-on-macos"
              mkdir -p "$TMPDIR"
              cargo nextest run && cargo test --doc
            '');
          unbuilt-checks-test = unbuiltChecksTest;

          # cargo publish uploads only what Cargo.toml's include list selects,
          # and builds that tarball rather than the working tree. A crate that
          # compiles here and not from the tarball is otherwise found by
          # whoever depends on it first, and the version cannot be withdrawn.
          #
          # The verify build catches anything the compiler would miss having.
          # It cannot catch a dropped library or binary: cargo drops those with
          # a warning and an exit code of zero, then verifies a tarball with
          # nothing in it. The tests are left out on purpose, so only the two
          # targets the crate exists to ship are fatal here.
          package = (checkOf "package" artifacts.dev [ ] ''
            set -o pipefail
            cargo package --offline --locked 2>&1 | tee package.log
            ! grep -qE "ignoring (library|binary) .* is not included" package.log
          '').overrideAttrs (_: { src = publishedSource; });
        } // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux { image = imageTest; };
      }
    ) // {
      # Overlays carry no system, so this sits outside eachSystem. A
      # consumer adds it to nixpkgs.overlays and reaches pkgs.beady-eye.
      #
      # pkgs.beady-eye is the package above, built against this flake's own
      # nixpkgs rather than the consumer's, because that is the derivation CI
      # pushed to the cache: built against `final` it is a derivation nothing
      # has built, and every nixpkgs bump on the consumer's side recompiles the
      # dependency tree for a tool that has not changed. pkgs.beady-eye-rebuilt
      # is that build, for a consumer who wants bdi linked against their own
      # nixpkgs and will pay for it.
      overlays.default = final: _prev: {
        beady-eye = self.packages.${final.stdenv.hostPlatform.system}.beady-eye;
        beady-eye-rebuilt = beadyEyeFor final;
      };
    };
}
