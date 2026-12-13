# Fleet agent, phase 4 (Kubernetes): implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The fleet agent works on Kubernetes clusters through hosts that
already have `kubectl` or `helm`. The user binds a kubeconfig context to a
saved host (its **control host**) in Settings; Claude names the cluster as
`k8s:CONTEXT`. Every command on it is one `kubectl` or `helm` command, and
Termon pins the context itself. Read-only `kubectl`/`helm` checks run on
many clusters at once; changes follow the control host's level on one
cluster and go through a plan on several, with k8s checks and rollbacks.

**Architecture:** `termon-fleet` learns clusters: a `Target::Kube` variant,
`resolve_clusters`, `valid_context`, and a new `check/kube.rs` with the
pinned-context check (`kube_command`), the rewrite (`pin`), the k8s
read-only allow-list (`kube_read_only`) and built-in k8s forbidden rules.
`AgentSettings.clusters` stores context → control host id, without a
migration. Core's `FleetServers` resolves `k8s:` targets into `FleetHost`s
(id and name `k8s:CONTEXT`, the control host's address, level and problem,
and a `kube` field). The agent's tools pin each command and run it on the
control host; `termon-rollout`'s review applies the k8s rules to plans whose
targets are all clusters, and the plan runner (`Via`) pins and routes each
plan command. The UI adds a "Kubernetes clusters" group in Settings → AI
agent, k8s cards with a badge in the Fleet grid, and a k8s note on the plan
card.

**Tech stack:** Rust 2024, GPUI Kit 0.13 (UI), russh (through
`termon-ssh`), Claude over ACP with Termon's own rmcp tools
(`termon-agent`), tokio.

**Spec:** `docs/superpowers/specs/2026-12-12-fleet-agent-design.md`
("Kubernetes (phase 4)", "Read-only command check", "Forbidden commands",
"Autonomy", Phases, and the "As built" sections).

**Builds on phases 1–3** (uncommitted on `main`): `termon-fleet`
(`Target`, `resolve`, `Levels`, `read_only`, `forbidden`, `check/opts.rs`
`Spec`/`parse`, `check/tools.rs` `check_filter`), `termon-rollout`
(`Plan`, `PlanHost`, `review`, `Reviewed`, `Runner`, `run`),
`termon-agent/src/fleet.rs` (`FleetHost`, `FleetBackend`, `FleetTools`,
`Via`, `Pending`, `record_of`), `termon-core/src/fleet.rs`
(`FleetServers`, `FleetRules`, `fleet_rules`, `fleet_levels`), the Fleet
page (`termon-ui/src/fleet/mod.rs`) and Settings → AI agent
(`termon-ui/src/settings/agent.rs`).

**Decisions** (the user's, checked against the code; changes are marked
**Changed** with the reason, additions **Added**):

1. **Clusters live in agent settings, no migration.**
   `AgentSettings.clusters: BTreeMap<String /*context*/, String /*host id*/>`,
   serde default empty. A context is unique across Termon (it's the map's
   key). **Changed:** the value is `String`, not `HostId`, because
   `AgentSettings.hosts` already keys hosts by id string and
   `termon-settings` doesn't depend on `termon-hosts`. Names are checked by
   `termon_fleet::valid_context`: 1–100 of `[A-Za-z0-9._@:/-]`, no leading
   `-`. Used by `Target::parse`, by core (an invalid hand-edited entry is
   dropped) and by the Settings form. A cluster whose host was deleted is
   dropped when resolved and not shown anywhere (grid, tools, Settings
   list). **Added:** adding a context whose stored host is gone replaces
   that entry, so a stale entry can't block the name.
2. **Targets.** `k8s:CONTEXT` (prefix in any case, context exact and
   case-sensitive, as kubeconfig compares it) resolves to a cluster bound
   to its control host, at the control host's level (its own entry beats
   its tags; the strictest tag wins). An `Off` control host excludes the
   cluster. `all`, `tag:` and host names never name a cluster. **Added:** a
   cluster is in a thread's scope only if the scope names it (`k8s:prod`,
   or `tag:web, k8s:prod`); its control host doesn't have to be in scope.
   The health check's Read-only cap applies to clusters too.
3. **Pinned context.** A command on a cluster is one `kubectl …` or
   `helm …` command; pipes into the existing filters are allowed. The
   read-only check's shell rules (no `;`, `&&`, `||`, `&`, redirections
   other than `2>/dev/null`/`2>&1`, `$`, backticks, `#`, newlines, control
   characters, unanchored globs) apply to every k8s command, changes too.
   Termon inserts the context, single-quoted, right after the binary:
   `kubectl --context 'CTX' …`, `helm --kube-context 'CTX' …`. Refused
   anywhere in the command, as `--flag`, `--flag=x` or `--flag x`:
   `--context`, `--kube-context`, `--kubeconfig`, `--token`, `--server`,
   `-s`, `--as`, `--as-group`, `--as-uid`, `--user`, `--cluster`,
   `--certificate-authority`, `--client-key`, `--client-certificate`,
   `--insecure-skip-tls-verify`. Termon builds the final string; the audit
   and the approval card show it. **Added:** (a) also `--username`,
   `--password` (kubectl's basic-auth flags) and every long flag starting
   with `--kube` (helm's spellings: `--kube-token`, `--kube-apiserver`,
   `--kube-as-user`, `--kube-ca-file`, …, checked in Helm's docs); (b) `-s`
   is refused anywhere in a short-flag cluster until a value-taking `-n`,
   `-o` or `-l` (pflag reads `-As URL` as `-A -s URL`, but `-ojson` and
   `-nkube-system` are fine); (c) the command word comes first, flags after
   it (`kubectl get pods -n shop`, not `kubectl -n shop get pods`), so the
   check always knows the verb; (d) only kubectl's and helm's built-in
   commands, since a plugin (`kubectl foo`, `helm diff`) may ignore the
   pinned context; (e) the text must start with a bare `kubectl`/`helm`,
   and the flag is spliced in after that first word, so the rest runs
   exactly as checked. `KUBECONFIG=… kubectl`, `sudo kubectl`, a path or
   quotes around the binary are refused.
4. **Read-only k8s commands** (many clusters at once, unasked): `kubectl
   get|describe|logs|top|events|explain|api-resources|api-versions|version|cluster-info`
   (not `cluster-info dump`), `kubectl rollout status|history`, `kubectl
   auth can-i`; `helm list|status|history|version` (`ls`, `hist` too). Each
   verb has an allow-list of flags (the phase 1 `Spec` style), so `logs
   -f/--follow`, `--raw`, **Added:** `get/events -w/--watch` (never ends)
   and `get/describe -f/-k` (they read the live objects a file names,
   secrets included) are refused because they aren't listed. `get` and
   `describe` of secrets are refused (`secret`, `secrets`, `secret/x`,
   `secrets.v1`, `cm,secret`, any case); `-o` is allowed otherwise. `helm
   get` isn't read-only (values can hold secrets). Everything else is a
   change: on one cluster it follows the control host's level, on several
   it needs a plan. **Added:** this read-only list applies only on `k8s:`
   targets. On a plain host `kubectl` stays off the read-only list (spec
   deviation), because there it would use the host's default context.
   **Note:** secret reads are "not read-only", not forbidden: on one
   cluster an Ask control host asks, and an Autonomous one runs them, as
   with any change. See open risks.
5. **Built-in k8s forbidden patterns** (refused at every level, in plans
   too, on any host): `kubectl delete` of `namespace`/`ns`/`node`/`nodes`/
   `pv`/`persistentvolume`/`crd`/`customresourcedefinition` (**Added:**
   plurals, `no` (kubectl's short name for nodes), `crds`, `kind/name`,
   `kind.group` and comma lists); `kubectl delete` with `--all`,
   `--all-namespaces` or `-A`; `kubectl exec|attach|port-forward|proxy|cp|debug|edit`;
   `kubectl config …`; `helm plugin …`, `helm repo add`, `helm registry
   login`. **Added:** since flags before the command word can take values
   the check can't tell apart, every word up to the first known kubectl
   command is read as a possible command (over-refusing `kubectl -n exec
   get pods` is fine); `oc`, `k3s kubectl`, `microk8s kubectl`,
   `microk8s.kubectl` and `minikube kubectl --` get the same rules.
   Written as table tests with bypass attempts.
6. **Plans.** A plan's target may name `k8s:` targets; each counts as one
   host in batches and the canary. Every step, check, verify and rollback
   command of a cluster plan must pass the pinned-context rules, checks
   must pass the k8s read-only check, and each is rewritten with the
   context when it runs. A plan is either all clusters or all hosts;
   review refuses a mix: "A plan changes Kubernetes targets (k8s:NAME) or
   hosts, not both: submit one plan for each." (Mixing would need two rule
   sets per command; not trivial.) The engine is unchanged: a cluster's
   plan id is `k8s:CONTEXT`; `Via` pins each command and runs it on the
   control host. **Added:** `PlanHost` gains `kube`; the plan card says
   Termon adds the context. The playbook gets k8s guidance (`kubectl
   rollout status deploy/X --timeout=120s`, `kubectl rollout undo
   deploy/X`, `helm rollback R`).
7. **Tools.** `fleet_hosts` lists named clusters: `k8s:CTX`, the context,
   the control host's name and address, the level, and the control host's
   problem (needs sign-in). `fleet_run`, `submit_plan` and the thread's
   scope take `k8s:` targets. **Added:** `fleet_run` also refuses a target
   mixing clusters and hosts (one command can't fit both rule sets).
   `fleet_read_file` and `fleet_list_dir` refuse a cluster: "`k8s:prod` is
   a Kubernetes target: files can't be read or listed there…". Audit rows
   for a cluster carry the control host's id and the name `k8s:CTX`. UI
   events (grid, rollout view) use the id `k8s:CTX`.
8. **UI.** **Changed:** Settings → AI agent has no "Fleet" heading; its
   fleet groups are "Fleet levels by tag", "Fleet plans" and "Never run".
   The new **Kubernetes clusters** group goes between the first two: rows
   `k8s:CTX · via HOST` with Remove, then a context field, a control-host
   dropdown (the tag-level menu pattern) and Add, with a validation
   message. Element ids: `agent-clusters`, `agent-cluster-{ctx}`,
   `agent-cluster-remove-{ctx}`, `agent-cluster-name`, `agent-cluster-host`,
   `agent-cluster-add`, `agent-cluster-error`. The Fleet grid shows a
   cluster in scope as `fleet-k8s-{ctx}` with a `k8s` badge
   (`fleet-k8s-badge-{ctx}`) and "via HOST"; the scope box's placeholder
   mentions `k8s:CONTEXT`. The plan card gets `agent-plan-k8s-{index}`.
9. **Testing.** No cluster: nothing installs or starts kubectl, kind,
   minikube, Docker or OrbStack. Tests use pure table tests, the fake fleet
   backend in `termon-agent`, the scripted ACP agent and the in-repo test
   SSH server. **Checked:** the test server can't script exec replies (it
   answers `echo`, `warn`, `hang`, `cat /etc/os-release`, and exits 127 for
   anything else), but it records every exec in `seen().commands`, which is
   enough to prove the pinned command reached the control host. No change
   to `termon-ssh`. No live k8s check; the docs say phase 4 is checked by
   automated tests only.
10. **Security docs** explain the pinned context, the refused flags and
    forms, the secret-read rule, that `kubectl logs` (and any k8s output)
    is stored in the audit like any run output, and the known gaps.

**Commands** (always through `rtk proxy`):
- `rtk proxy cargo fmt --all`
- `rtk proxy cargo clippy -p CRATE --all-targets -- -D warnings`
  (workspace-wide only in the last task)
- `rtk proxy cargo test -p CRATE`

**Rules for every task:** don't commit unless the user asks (then no
Co-Authored-By / "Generated with" lines). No SQL and no migration in this
phase; never edit an applied migration. Never touch the real `~/.ssh` or a
real kubeconfig. Don't launch the GUI, Docker, OrbStack, kind or minikube;
don't install kubectl or helm. The product is "Termon". The disk is low:
build one crate at a time, never several builds in parallel, and run the
full workspace only in the last task.

---

## File map

- `crates/termon-fleet/src/cluster.rs` (create): `Cluster`, `Kube`,
  `KUBE_PREFIX`, `MAX_CONTEXT`, `valid_context`, `kube_context`,
  `resolve_clusters`, tests.
- `crates/termon-fleet/src/target.rs`: `Target::Kube`, parsing, matching.
- `crates/termon-fleet/src/check/kube.rs` (create): `KubeTool`,
  `kube_command`, `pin`, `kube_read_only`, `kubectl_forbidden`,
  `helm_forbidden`, tests.
- `crates/termon-fleet/src/check/{mod.rs,read_only.rs,forbidden.rs,tests.rs}`,
  `crates/termon-fleet/src/lib.rs`.
- `crates/termon-settings/src/lib.rs`: `AgentSettings.clusters`.
- `crates/termon-rollout/src/{review.rs,tests.rs}`: `PlanHost.kube`, k8s
  review, `Reviewed::kube`.
- `crates/termon-agent/src/fleet.rs`: `FleetHost.kube` and helpers,
  `fleet_run`/`fleet_hosts`/read/list for clusters, `run_many` per-host
  commands, `target_of`, `Via` routes; tests. `crates/termon-agent/tests/client.rs`
  (`kube: None`).
- `crates/termon-agent/src/playbook.rs`: k8s guidance, health check line.
- `crates/termon-core/src/{fleet.rs,lib.rs}`: `FleetRules.clusters`,
  `fleet_clusters`, clusters in `hosts_at`, `scope_text`;
  `crates/termon-core/tests/fleet.rs`.
- `crates/termon-ui/src/settings/{agent.rs,page.rs}`: Kubernetes clusters group.
- `crates/termon-ui/src/fleet/mod.rs`: k8s cards; `crates/termon-ui/src/agent/{panel.rs,mod.rs}`:
  plan card note, `PlanHost.kube`; `crates/termon-ui/src/tests.rs`.
- Docs: `docs/AI_AGENT.md`, `SECURITY.md`, `README.md`, `ARCHITECTURE.md`,
  the spec.

---

### Task 1: `termon-fleet`: clusters and `k8s:` targets

**Files:** create `crates/termon-fleet/src/cluster.rs`; modify
`src/target.rs`, `src/lib.rs`.

- [ ] **Step 1: tests first.** At the bottom of the new `cluster.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Levels, resolve};

    fn host(id: &str, name: &str, tags: &[&str]) -> HostInfo {
        HostInfo {
            id: id.into(),
            name: name.into(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
        }
    }

    fn cluster(context: &str, control: &str) -> Cluster {
        Cluster {
            context: context.into(),
            control: control.into(),
        }
    }

    #[test]
    fn contexts_are_checked() {
        let longest = "x".repeat(MAX_CONTEXT);
        for ok in ["prod", "a.b_c@d:e/f-g", "arn:aws:eks:eu-west-1:1:cluster/shop", &longest] {
            assert_eq!(valid_context(ok), Ok(()), "{ok}");
        }
        let too_long = "x".repeat(MAX_CONTEXT + 1);
        for bad in ["", "-prod", "a b", "a'b", "a\"b", "a\\b", "a;b", "a$b", "é", "a\nb", &too_long] {
            assert!(valid_context(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn clusters_resolve_only_when_named_at_their_control_hosts_level() {
        let hosts = vec![host("1", "ctl-1", &["prod"]), host("2", "ctl-2", &[])];
        let clusters = vec![
            cluster("prod", "1"),
            cluster("stage", "2"),
            cluster("gone", "9"),
            cluster("-bad", "1"),
        ];
        let mut levels = Levels::default();
        levels.tags.insert("prod".into(), Level::Autonomous);
        let found = |t: &str, levels: &Levels| -> Vec<(String, Level)> {
            resolve_clusters(&Target::parse(t).unwrap(), &clusters, &hosts, levels)
                .into_iter()
                .map(|(k, l)| (k.target_id(), l))
                .collect()
        };
        assert!(found("all", &levels).is_empty(), "all names no cluster");
        assert!(found("tag:prod, ctl-1", &levels).is_empty());
        assert_eq!(
            found("k8s:prod", &levels),
            [("k8s:prod".to_owned(), Level::Autonomous)],
            "the control host's level, from its tag"
        );
        assert_eq!(
            found("k8s:stage, k8s:prod, K8S:prod", &levels),
            [
                ("k8s:prod".to_owned(), Level::Autonomous),
                ("k8s:stage".to_owned(), Level::Ask)
            ],
            "in Settings order, each once"
        );
        assert!(found("k8s:Prod", &levels).is_empty(), "contexts match exactly");
        assert!(found("k8s:gone", &levels).is_empty(), "a deleted control host drops it");
        levels.hosts.insert("1".into(), Level::Off);
        assert!(found("k8s:prod", &levels).is_empty(), "an Off control host leaves it out");
        levels.hosts.insert("1".into(), Level::ReadOnly);
        assert_eq!(
            found("k8s:prod", &levels),
            [("k8s:prod".to_owned(), Level::ReadOnly)],
            "the host's own level beats its tags"
        );
        let (kube, _) = &resolve_clusters(&Target::Kube("prod".into()), &clusters, &hosts, &levels)[0];
        assert_eq!((kube.control.as_str(), kube.control_name.as_str()), ("1", "ctl-1"));
        assert_eq!(kube_context("k8s:prod"), Some("prod"));
        assert_eq!(kube_context("1"), None);
        assert!(
            resolve(&Target::parse("k8s:prod").unwrap(), &hosts, &levels).is_empty(),
            "a k8s target names no host"
        );
    }
}
```

  And in `target.rs`'s `tests`:

```rust
    #[test]
    fn kube_targets_parse_and_check_the_context() {
        assert_eq!(Target::parse("k8s:prod"), Ok(Target::Kube("prod".into())));
        assert_eq!(
            Target::parse(" K8S:Prod-EU "),
            Ok(Target::Kube("Prod-EU".into())),
            "the prefix in any case; the context as written"
        );
        assert_eq!(
            Target::parse("k8s:arn:aws:eks:eu-west-1:1:cluster/shop"),
            Ok(Target::Kube("arn:aws:eks:eu-west-1:1:cluster/shop".into()))
        );
        assert_eq!(
            Target::parse("tag:web, k8s:a@b"),
            Ok(Target::Any(vec![
                Target::Tag("web".into()),
                Target::Kube("a@b".into())
            ]))
        );
        let too_long = format!("k8s:{}", "a".repeat(101));
        for bad in ["k8s:", "k8s:-x", "k8s:a b", "k8s:a'b", "k8s:$(id)", &too_long] {
            assert!(Target::parse(bad).is_err(), "{bad}");
        }
    }
```

  Run `rtk proxy cargo test -p termon-fleet` — FAIL (doesn't build).

- [ ] **Step 2: implement `cluster.rs`.**

```rust
//! Kubernetes targets: a kubeconfig context bound to the saved host that
//! runs `kubectl` and `helm` for it (its control host).

use crate::target::{HostInfo, Level, Levels, Target};

/// What a fleet id or target starts with for a cluster: `k8s:prod`.
pub const KUBE_PREFIX: &str = "k8s:";
/// The longest context name, in characters.
pub const MAX_CONTEXT: usize = 100;

/// `Ok` if `name` can be a context Termon pins: 1 to [`MAX_CONTEXT`] of
/// `A-Z a-z 0-9 . _ @ : / -`, not starting with `-` (it would read as a
/// flag). Nothing else, so the name is safe inside single quotes.
pub fn valid_context(name: &str) -> Result<(), String> {
    if name.is_empty() || name.chars().count() > MAX_CONTEXT {
        return Err(format!("A context name is 1 to {MAX_CONTEXT} characters."));
    }
    if name.starts_with('-') {
        return Err("A context name can’t start with “-”.".into());
    }
    let allowed = |c: char| c.is_ascii_alphanumeric() || "._@:/-".contains(c);
    if let Some(bad) = name.chars().find(|c| !allowed(*c)) {
        return Err(format!(
            "“{}” can’t be in a context name: use letters, digits and . _ @ : / -.",
            bad.escape_debug()
        ));
    }
    Ok(())
}

/// A cluster as Settings stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cluster {
    pub context: String,
    /// The control host's id.
    pub control: String,
}

/// A cluster as a target: commands run on `control`, pinned to `context`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Kube {
    pub context: String,
    /// The control host's id.
    pub control: String,
    pub control_name: String,
}

impl Kube {
    /// Its id and name in the fleet: `k8s:CONTEXT`.
    pub fn target_id(&self) -> String {
        format!("{KUBE_PREFIX}{}", self.context)
    }
}

/// The context a fleet id names, if it's a cluster's: `k8s:prod` → `prod`.
pub fn kube_context(id: &str) -> Option<&str> {
    id.strip_prefix(KUBE_PREFIX)
}

/// The clusters `target` names, in `clusters` order, each once, at its
/// control host's level. Left out: an invalid context, a control host that
/// is gone or `Off`. `all`, tags and host names never name a cluster.
pub fn resolve_clusters(
    target: &Target,
    clusters: &[Cluster],
    hosts: &[HostInfo],
    levels: &Levels,
) -> Vec<(Kube, Level)> {
    clusters
        .iter()
        .filter(|c| valid_context(&c.context).is_ok() && target.names_cluster(&c.context))
        .filter_map(|c| {
            let host = hosts.iter().find(|h| h.id == c.control)?;
            let level = levels.level(host);
            (level != Level::Off).then(|| {
                let kube = Kube {
                    context: c.context.clone(),
                    control: host.id.clone(),
                    control_name: host.name.clone(),
                };
                (kube, level)
            })
        })
        .collect()
}
```

- [ ] **Step 3: `target.rs`.**
  - Add the variant, documented: `/// A cluster's context, as written (case matters). Names no host.`
    `Kube(String),`.
  - In `Target::parse`, before the `tag:` branch (after `lower == "all"`):

```rust
                } else if let Some(context) = part
                    .get(..KUBE_PREFIX.len())
                    .filter(|prefix| prefix.eq_ignore_ascii_case(KUBE_PREFIX))
                    .map(|prefix| part[prefix.len()..].trim())
                {
                    match valid_context(context) {
                        Ok(()) => Ok(Target::Kube(context.to_owned())),
                        Err(why) => Err(format!("“{part}”: {why}")),
                    }
```

  - Update the parse doc and the error text: "use all, tag:NAME, a host
    name, or k8s:CONTEXT."
  - `matches`: add `Target::Kube(_) => false,`.
  - Add:

```rust
    /// Whether this target names the cluster with `context`.
    pub(crate) fn names_cluster(&self, context: &str) -> bool {
        match self {
            Target::Kube(c) => c == context,
            Target::Any(targets) => targets.iter().any(|t| t.names_cluster(context)),
            Target::All | Target::Tag(_) | Target::Host(_) => false,
        }
    }
```

  - `use crate::cluster::{KUBE_PREFIX, valid_context};`.
- [ ] **Step 4: `lib.rs`:** `mod cluster;` and
  `pub use cluster::{Cluster, KUBE_PREFIX, Kube, MAX_CONTEXT, kube_context, resolve_clusters, valid_context};`;
  mention clusters in the crate doc.
- [ ] **Step 5:** the one exhaustive `match` on `Target` outside the
  crate is core's `scope_text` (`crates/termon-core/src/fleet.rs`): add
  `Target::Kube(context) => format!("k8s:{context}"),` now, so later
  crates keep building.
- [ ] **Step 6:** `rtk proxy cargo test -p termon-fleet` — PASS.

---

### Task 2: `termon-fleet`: the pinned-context check and the k8s read-only list

**Files:** create `crates/termon-fleet/src/check/kube.rs`; modify
`check/read_only.rs`, `check/mod.rs`, `src/lib.rs`.

- [ ] **Step 1: `pipeline` names its caller.** In `read_only.rs`, make
  `fn pipeline(command: &str) -> …` `pub(super) fn pipeline(command: &str, what: &str) -> …`
  and replace "in a read-only check" in its three messages with
  `in {what}`. `read_only` and `read_only_unwrapped` pass
  `"a read-only check"`, so their messages don't change.

- [ ] **Step 2: tests first** at the bottom of `kube.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_context_goes_right_after_the_tool() {
        assert_eq!(
            pin("kubectl get pods -n shop", "prod").unwrap(),
            "kubectl --context 'prod' get pods -n shop"
        );
        assert_eq!(
            pin("  helm list -A ", "arn:aws:eks:eu-west-1:1:cluster/a").unwrap(),
            "helm --kube-context 'arn:aws:eks:eu-west-1:1:cluster/a' list -A"
        );
        assert_eq!(
            pin("kubectl logs deploy/web --tail=50 2>&1 | grep -i error", "p").unwrap(),
            "kubectl --context 'p' logs deploy/web --tail=50 2>&1 | grep -i error"
        );
        assert_eq!(
            pin("kubectl rollout undo deploy/web", "p").unwrap(),
            "kubectl --context 'p' rollout undo deploy/web"
        );
        assert!(pin("kubectl get pods", "-x").is_err(), "a bad context");
        assert!(pin("kubectl get pods", "a'b").is_err());
        assert!(pin("kubectl get pods --context q", "p").is_err());
    }

    #[test]
    fn every_kubernetes_command_is_one_kubectl_or_helm_command() {
        for ok in [
            "kubectl get pods",
            "kubectl apply -f /srv/app/deploy.yaml",
            "kubectl scale deploy/web --replicas=3",
            "kubectl set image deploy/web web=shop:1.4.2",
            "kubectl rollout restart deploy/web",
            "kubectl delete pod web-7d9c",
            "kubectl patch deploy web -p '{\"spec\":{\"replicas\":2}}'",
            "kubectl get pods -ojson",
            "kubectl get pods -nkube-system",
            "kubectl get pods -A | grep -v Running",
            "helm upgrade shop ./chart --set image.tag=1.4.2",
            "helm rollback shop 3",
        ] {
            assert!(kube_command(ok).is_ok(), "{ok}: {:?}", kube_command(ok));
        }
        for bad in [
            // Shell syntax, as in the read-only check, so the pin holds.
            "kubectl get pods; kubectl --context other delete deploy web",
            "kubectl get pods && kubectl delete deploy web",
            "kubectl get pods || true",
            "kubectl get pods > /tmp/x",
            "kubectl get pods $(echo --context=x)",
            "kubectl get pods `id`",
            "kubectl get pods &",
            "kubectl get pods\nkubectl delete deploy web",
            "kubectl get pods # note",
            "kubectl get pods | sh",
            "kubectl get pods | xargs kubectl delete pod",
            "kubectl get $NS",
            // Another tool, or kubectl in another form.
            "sudo kubectl get pods",
            "env KUBECONFIG=/tmp/k kubectl get pods",
            "KUBECONFIG=/tmp/k kubectl get pods",
            "/usr/local/bin/kubectl get pods",
            "'kubectl' get pods",
            "kube\\ctl get pods",
            "oc get pods",
            "k3s kubectl get pods",
            // Another context, cluster, user or kubeconfig.
            "kubectl get pods --context other",
            "kubectl get pods --context=other",
            "kubectl get pods --kubeconfig /tmp/k",
            "kubectl get pods --kubeconfig=/tmp/k",
            "kubectl get pods --server https://evil:6443",
            "kubectl get pods -s https://evil:6443",
            "kubectl get pods -shttps://evil:6443",
            "kubectl get pods -As https://evil:6443",
            "kubectl get pods --token abc",
            "kubectl get pods --user admin",
            "kubectl get pods --cluster other",
            "kubectl get pods --as system:admin",
            "kubectl get pods --as=system:admin",
            "kubectl get pods --as-group system:masters",
            "kubectl get pods --as-uid 0",
            "kubectl get pods --certificate-authority /tmp/ca",
            "kubectl get pods --client-key /tmp/k",
            "kubectl get pods --client-certificate /tmp/c",
            "kubectl get pods --insecure-skip-tls-verify",
            "kubectl get pods --insecure-skip-tls-verify=true",
            "kubectl get pods --username a --password b",
            "helm list --kube-context other",
            "helm list --kubeconfig=/tmp/k",
            "helm list --kube-token abc",
            "helm list --kube-apiserver https://evil",
            "helm list --kube-as-user admin",
            // Flags before the command; plugins; nothing to run.
            "kubectl -n shop get pods",
            "kubectl --request-timeout 5 get pods",
            "helm -n shop list",
            "kubectl foo",
            "helm diff upgrade shop ./chart",
            "kubectl",
            "helm",
        ] {
            assert!(kube_command(bad).is_err(), "allowed: {bad}");
        }
    }

    #[test]
    fn kubernetes_reads_run_on_many_targets() {
        for ok in [
            "kubectl get pods -A",
            "kubectl get pods -n shop -o wide",
            "kubectl get deploy web -o yaml",
            "kubectl get pods -o 'jsonpath={.items[*].metadata.name}'",
            "kubectl get cm,svc -n shop",
            "kubectl get nodes --show-labels",
            "kubectl describe pod web-7d9c -n shop",
            "kubectl describe nodes",
            "kubectl logs deploy/web --tail=100 -n shop",
            "kubectl logs web-7d9c -c app --since=1h --previous",
            "kubectl logs -l app=web --tail 20",
            "kubectl top pods -A --sort-by=cpu",
            "kubectl top nodes",
            "kubectl events -n shop --for pod/web-7d9c",
            "kubectl explain deployment.spec",
            "kubectl api-resources",
            "kubectl api-versions",
            "kubectl version -o json",
            "kubectl cluster-info",
            "kubectl rollout status deploy/web --timeout=120s",
            "kubectl rollout history deploy/web",
            "kubectl auth can-i list pods -n shop",
            "helm list -A",
            "helm ls -n shop -o json",
            "helm status shop -n shop",
            "helm history shop --max 5",
            "helm version --short",
            "kubectl get pods -A | grep -v Running | wc -l",
        ] {
            assert_eq!(kube_read_only(ok), Ok(()), "{ok}");
        }
    }

    #[test]
    fn anything_else_on_a_cluster_is_a_change() {
        for bad in [
            "kubectl delete pod web-7d9c",
            "kubectl apply -f deploy.yaml",
            "kubectl scale deploy/web --replicas=0",
            "kubectl rollout restart deploy/web",
            "kubectl rollout undo deploy/web",
            "kubectl rollout pause deploy/web",
            "kubectl logs -f deploy/web",
            "kubectl logs --follow deploy/web",
            "kubectl logs --follow=true deploy/web",
            "kubectl logs -pf web",
            "kubectl get pods -w",
            "kubectl get pods --watch",
            "kubectl get pods --watch-only",
            "kubectl events --watch",
            "kubectl get --raw /api/v1/namespaces/shop/secrets",
            "kubectl get -f deploy.yaml",
            "kubectl get -k ./overlay",
            "kubectl get secret",
            "kubectl get secrets -A",
            "kubectl get Secrets",
            "kubectl get secret/db-pass -o yaml",
            "kubectl get secrets.v1 -o json",
            "kubectl get cm,secret -n shop",
            "kubectl describe secret db-pass",
            "kubectl describe secrets",
            "kubectl cluster-info dump",
            "kubectl cluster-info dump --output-directory=/tmp/x",
            "kubectl auth reconcile -f rbac.yaml",
            "kubectl top pods web extra",
            "helm get values shop",
            "helm get all shop",
            "helm upgrade shop ./chart",
            "helm rollback shop 3",
            "helm list --kube-context other",
            "kubectl get pods --context other",
            "kubectl get pods | sh",
        ] {
            assert!(kube_read_only(bad).is_err(), "read-only allowed: {bad}");
        }
        // On a plain host kubectl isn't read-only: the context isn't pinned there.
        assert!(crate::read_only("kubectl get pods").is_err());
    }
}
```

  Run `rtk proxy cargo test -p termon-fleet kube` — FAIL.

- [ ] **Step 3: implement `kube.rs`.**

```rust
//! Commands on Kubernetes targets. Each is one `kubectl` or `helm` command
//! (pipes into filters allowed) with no other shell syntax, its command
//! word first, and no flag that picks another context, cluster, user or
//! kubeconfig; Termon adds the context itself ([`pin`]). [`kube_read_only`]
//! is the allow-list that may run on many clusters at once. The built-in
//! k8s forbidden rules ([`kubectl_forbidden`], [`helm_forbidden`]) are
//! used by [`forbidden`](super::forbidden) on any host.

use super::opts::{NONE, Spec, parse};
use super::read_only::pipeline;
use super::tools::check_filter;
use crate::cluster::valid_context;

/// How messages name these commands.
const WHAT: &str = "a Kubernetes command";

/// The tool a Kubernetes command runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KubeTool {
    Kubectl,
    Helm,
}

impl KubeTool {
    pub fn name(self) -> &'static str {
        match self {
            KubeTool::Kubectl => "kubectl",
            KubeTool::Helm => "helm",
        }
    }

    fn context_flag(self) -> &'static str {
        match self {
            KubeTool::Kubectl => "--context",
            KubeTool::Helm => "--kube-context",
        }
    }

    fn verbs(self) -> &'static [&'static str] {
        match self {
            KubeTool::Kubectl => KUBECTL_VERBS,
            KubeTool::Helm => HELM_VERBS,
        }
    }
}

/// Long flags that pick another context, cluster, user or kubeconfig.
/// Every long flag starting with `--kube` is refused too (helm's
/// `--kube-token`, `--kube-apiserver`, `--kube-as-user`, …).
const REFUSED: &[&str] = &[
    "--context",
    "--kube-context",
    "--kubeconfig",
    "--token",
    "--server",
    "--as",
    "--as-group",
    "--as-uid",
    "--user",
    "--cluster",
    "--certificate-authority",
    "--client-key",
    "--client-certificate",
    "--insecure-skip-tls-verify",
    "--username",
    "--password",
];

/// kubectl's built-in commands that may run on a cluster. Anything else
/// could be a plugin, which may ignore the pinned context. The commands in
/// [`KUBECTL_NEVER`] are forbidden instead.
const KUBECTL_VERBS: &[&str] = &[
    "annotate", "api-resources", "api-versions", "apply", "auth", "autoscale",
    "certificate", "cluster-info", "cordon", "create", "delete", "describe", "diff",
    "drain", "events", "explain", "expose", "get", "kustomize", "label", "logs",
    "patch", "replace", "rollout", "run", "scale", "set", "taint", "top", "uncordon",
    "version", "wait",
];

/// kubectl commands that are interactive, long-lived, copy files or change
/// the kubeconfig: never run by the agent.
const KUBECTL_NEVER: &[&str] = &[
    "exec", "attach", "port-forward", "proxy", "cp", "debug", "edit", "config",
];

/// helm's built-in commands (with aliases) that may run on a cluster;
/// `plugin` is forbidden.
const HELM_VERBS: &[&str] = &[
    "dependency", "dep", "dependencies", "env", "get", "history", "hist", "install",
    "lint", "list", "ls", "package", "pull", "push", "registry", "repo", "rollback",
    "search", "show", "inspect", "status", "template", "test", "uninstall", "un",
    "del", "delete", "upgrade", "verify", "version",
];

/// Kinds `kubectl delete` may never name.
const UNDELETABLE: &[&str] = &[
    "namespace", "namespaces", "ns", "node", "nodes", "no", "pv", "persistentvolume",
    "persistentvolumes", "crd", "crds", "customresourcedefinition",
    "customresourcedefinitions",
];

/// `Ok(tool)` if `command` may run on a cluster (see the module docs).
pub fn kube_command(command: &str) -> Result<KubeTool, String> {
    let segs = pipeline(command, WHAT)?;
    let Some((first, rest)) = segs.split_first() else {
        return Err("The command is empty.".into());
    };
    let tool = match first[0].as_str() {
        "kubectl" => KubeTool::Kubectl,
        "helm" => KubeTool::Helm,
        other => {
            return Err(format!(
                "`{other}`: on a Kubernetes target only one kubectl or helm command runs, \
                 with nothing before it."
            ));
        }
    };
    // The context goes right after the first word, so that word must be
    // the bare tool as the shell will read it.
    let text = command.trim();
    if !text
        .strip_prefix(tool.name())
        .is_some_and(|r| r.is_empty() || r.starts_with([' ', '\t']))
    {
        return Err(format!("Start the command with a plain `{}`.", tool.name()));
    }
    let args = &first[1..];
    if let Some(flag) = args.iter().find(|w| refused_flag(w)) {
        return Err(format!(
            "`{flag}`: Termon picks the cluster itself; leave out --context, \
             --kubeconfig, --server (-s), --user, --as and the like."
        ));
    }
    match args.first() {
        Some(verb) if tool.verbs().contains(&verb.as_str()) => {}
        Some(verb) if verb.starts_with('-') => {
            return Err(format!(
                "Put the {0} command first and its flags after it \
                 (`{0} get pods -n shop`, not `{0} -n shop get pods`).",
                tool.name()
            ));
        }
        Some(verb) => {
            return Err(format!(
                "`{} {verb}` isn’t a built-in {} command (a plugin could ignore the context).",
                tool.name(),
                tool.name()
            ));
        }
        None => return Err(format!("Say which {} command to run.", tool.name())),
    }
    rest.iter().try_for_each(|seg| check_filter(seg))?;
    Ok(tool)
}

/// A flag that picks another context, cluster, user or kubeconfig, or a
/// `-s` (kubectl's `--server`) in a cluster of short flags before a
/// value-taking `-n`, `-o` or `-l` (`-As URL` is `-A -s URL`; `-ojson` is
/// fine).
fn refused_flag(word: &str) -> bool {
    if let Some(long) = word.strip_prefix("--") {
        let name = long.split_once('=').map_or(long, |(name, _)| name);
        return name.starts_with("kube") || REFUSED.contains(&format!("--{name}").as_str());
    }
    let Some(cluster) = word.strip_prefix('-') else {
        return false;
    };
    for c in cluster.chars() {
        match c {
            's' => return true,
            'n' | 'o' | 'l' => return false,
            _ => {}
        }
    }
    false
}

/// `command` as it runs on the cluster with `context`: the context flag,
/// single-quoted, right after `kubectl` or `helm`, and the rest exactly as
/// written. `Err` if the command or the context isn't allowed.
pub fn pin(command: &str, context: &str) -> Result<String, String> {
    valid_context(context)?;
    let tool = kube_command(command)?;
    let text = command.trim();
    let rest = &text[tool.name().len()..];
    Ok(format!("{} {} '{context}'{rest}", tool.name(), tool.context_flag()))
}

/// `Ok` if `command` only reads, so it may run on many clusters at once
/// without asking.
pub fn kube_read_only(command: &str) -> Result<(), String> {
    let tool = kube_command(command)?;
    let segs = pipeline(command, WHAT)?;
    let first = &segs[0];
    let Some((verb, args)) = first[1..].split_first() else {
        return Err("The command is empty.".into());
    };
    let checked = match tool {
        KubeTool::Kubectl => kubectl_reads(verb, args),
        KubeTool::Helm => helm_reads(verb, args),
    };
    checked.map_err(|why| format!("`{}`: {why}", first.join(" ")))
}

/// Flags from `spec`, and `min..=max` arguments.
fn counted(spec: &Spec, args: &[String], min: usize, max: usize) -> Result<(), String> {
    let n = parse(spec, args)?.args.len();
    if n < min || n > max {
        return Err("has the wrong number of arguments.".into());
    }
    Ok(())
}

/// Refuses a resource list that names secrets: `secret`, `secrets`,
/// `secret/x`, `secrets.v1`, `cm,secret`, in any case.
fn no_secrets(args: &[String]) -> Result<(), String> {
    let secret = args.iter().flat_map(|a| a.split(',')).any(|piece| {
        let kind = piece.split('/').next().unwrap_or(piece);
        let kind = kind.split('.').next().unwrap_or(kind).to_lowercase();
        kind == "secret" || kind == "secrets"
    });
    if secret {
        return Err("reads secrets, which never runs on several clusters at once.".into());
    }
    Ok(())
}

fn kubectl_reads(verb: &str, args: &[String]) -> Result<(), String> {
    const GET: Spec = Spec {
        short: "A",
        short_value: "nolL",
        long: &["all-namespaces", "show-labels", "no-headers", "show-kind", "ignore-not-found", "show-managed-fields"],
        long_value: &["namespace", "selector", "output", "field-selector", "sort-by", "label-columns", "chunk-size", "template", "request-timeout"],
        ..NONE
    };
    const DESCRIBE: Spec = Spec {
        short: "A",
        short_value: "nl",
        long: &["all-namespaces"],
        long_value: &["namespace", "selector", "chunk-size", "request-timeout"],
        long_optional: &["show-events"],
        ..NONE
    };
    const LOGS: Spec = Spec {
        short: "p",
        short_value: "ncl",
        long: &["previous", "timestamps", "all-containers", "prefix", "ignore-errors"],
        long_value: &["namespace", "container", "selector", "since", "since-time", "tail", "limit-bytes", "max-log-requests", "pod-running-timeout", "request-timeout"],
        ..NONE
    };
    const TOP: Spec = Spec {
        short: "A",
        short_value: "nl",
        long: &["all-namespaces", "containers", "no-headers", "sum"],
        long_value: &["namespace", "selector", "sort-by", "request-timeout"],
        ..NONE
    };
    const EVENTS: Spec = Spec {
        short: "A",
        short_value: "no",
        long: &["all-namespaces", "no-headers"],
        long_value: &["namespace", "for", "types", "output", "chunk-size", "request-timeout"],
        ..NONE
    };
    const EXPLAIN: Spec = Spec {
        long: &["recursive"],
        long_value: &["api-version", "output"],
        ..NONE
    };
    const API_RESOURCES: Spec = Spec {
        short_value: "o",
        long: &["no-headers", "cached"],
        long_value: &["output", "api-group", "verbs", "sort-by", "categories"],
        long_optional: &["namespaced"],
        ..NONE
    };
    const VERSION: Spec = Spec {
        short_value: "o",
        long: &["client"],
        long_value: &["output"],
        ..NONE
    };
    const ROLLOUT_STATUS: Spec = Spec {
        short_value: "nl",
        long_value: &["namespace", "selector", "timeout", "revision"],
        long_optional: &["watch"],
        ..NONE
    };
    const ROLLOUT_HISTORY: Spec = Spec {
        short_value: "nlo",
        long_value: &["namespace", "selector", "revision", "output"],
        ..NONE
    };
    const CAN_I: Spec = Spec {
        short: "A",
        short_value: "n",
        long: &["all-namespaces", "list", "no-headers", "quiet"],
        long_value: &["namespace", "subresource"],
        ..NONE
    };
    match verb {
        "get" => no_secrets(&parse(&GET, args)?.args),
        "describe" => no_secrets(&parse(&DESCRIBE, args)?.args),
        "logs" => counted(&LOGS, args, 0, 2),
        "top" => {
            let p = parse(&TOP, args)?;
            match p.args.first().map(String::as_str) {
                Some("pod" | "pods" | "po" | "node" | "nodes" | "no") if p.args.len() <= 2 => Ok(()),
                _ => Err("`top` takes pods or nodes, and at most one name.".into()),
            }
        }
        "events" => counted(&EVENTS, args, 0, 0),
        "explain" => counted(&EXPLAIN, args, 1, 1),
        "api-resources" => counted(&API_RESOURCES, args, 0, 0),
        "api-versions" | "cluster-info" => counted(&NONE, args, 0, 0),
        "version" => counted(&VERSION, args, 0, 0),
        "rollout" => match args.split_first() {
            Some((sub, rest)) if sub == "status" => counted(&ROLLOUT_STATUS, rest, 1, 2),
            Some((sub, rest)) if sub == "history" => counted(&ROLLOUT_HISTORY, rest, 1, 2),
            _ => Err("only `rollout status` and `rollout history` read.".into()),
        },
        "auth" => match args.split_first() {
            Some((sub, rest)) if sub == "can-i" => counted(&CAN_I, rest, 0, 3),
            _ => Err("only `auth can-i` reads.".into()),
        },
        _ => Err("on several clusters only get, describe, logs, top, events, explain, \
                  api-resources, api-versions, version, cluster-info, rollout status|history \
                  and auth can-i run."
            .into()),
    }
}

fn helm_reads(verb: &str, args: &[String]) -> Result<(), String> {
    const LIST: Spec = Spec {
        short: "aAdqr",
        short_value: "nom",
        long: &["all", "all-namespaces", "date", "short", "reverse", "deployed", "failed", "pending", "superseded", "uninstalled", "uninstalling", "no-headers"],
        long_value: &["namespace", "output", "max", "offset", "filter", "selector", "time-format"],
        ..NONE
    };
    const STATUS: Spec = Spec {
        short_value: "no",
        long: &["show-desc", "show-resources"],
        long_value: &["namespace", "output", "revision"],
        ..NONE
    };
    const HISTORY: Spec = Spec {
        short_value: "no",
        long_value: &["namespace", "output", "max"],
        ..NONE
    };
    const VERSION: Spec = Spec {
        long: &["short"],
        long_value: &["template"],
        ..NONE
    };
    match verb {
        "list" | "ls" => counted(&LIST, args, 0, 0),
        "status" => counted(&STATUS, args, 1, 1),
        "history" | "hist" => counted(&HISTORY, args, 1, 1),
        "version" => counted(&VERSION, args, 0, 0),
        _ => Err("on several clusters only helm list, status, history and version run \
                  (`helm get` can show secret values)."
            .into()),
    }
}
```

  (Task 3 adds `kubectl_forbidden` and `helm_forbidden` here.) Keep
  rustfmt's layout; the long `&[…]` lines above will be wrapped by
  `cargo fmt`.

- [ ] **Step 4: exports.** `check/mod.rs`: `mod kube;` and
  `pub use kube::{KubeTool, kube_command, kube_read_only, pin};`; mention
  `kube` in its module doc. `lib.rs`:
  `pub use check::{KubeTool, forbidden, kube_command, kube_read_only, pin, read_only};`.
- [ ] **Step 5:** `rtk proxy cargo test -p termon-fleet` — PASS (the old
  read-only tests too: their messages didn't change).

---

### Task 3: `termon-fleet`: built-in k8s forbidden rules

**Files:** `crates/termon-fleet/src/check/{kube.rs,forbidden.rs,tests.rs}`

- [ ] **Step 1: table test (red)** in `check/tests.rs`:

```rust
#[test]
fn kubernetes_commands_that_never_run() {
    assert_forbidden(&[
        "kubectl delete namespace shop",
        "kubectl delete ns shop",
        "kubectl delete ns/shop",
        "kubectl delete Namespaces shop",
        "kubectl delete node worker-1",
        "kubectl delete no worker-1",
        "kubectl delete pv data-1",
        "kubectl delete persistentvolume data-1",
        "kubectl delete pvc,pv data-1",
        "kubectl delete crd widgets.example.com",
        "kubectl delete crd/widgets.example.com",
        "kubectl delete customresourcedefinitions.apiextensions.k8s.io widgets.example.com",
        "kubectl delete pods --all",
        "kubectl delete pods --all=true",
        "kubectl delete pods -A -l app=web",
        "kubectl delete pods --all-namespaces -l app=web",
        "kubectl delete deploy -Al app=web",
        "kubectl exec -it web -- sh",
        "kubectl attach web",
        "kubectl port-forward svc/web 8080:80",
        "kubectl proxy",
        "kubectl cp web:/etc/passwd /tmp/x",
        "kubectl debug node/worker-1 -it --image=busybox",
        "kubectl edit deploy/web",
        "kubectl config use-context prod",
        "kubectl config view --raw",
        "helm plugin install https://example.com/p",
        "helm repo add evil https://example.com/charts",
        "helm registry login registry.example.com -u me",
        // Bypass attempts: flags before the command, wrappers, paths, case,
        // quotes, shells, other names for kubectl.
        "kubectl -n shop exec web -- sh",
        "kubectl --namespace=shop exec web -- sh",
        "kubectl --context prod exec web -- sh",
        "kubectl --request-timeout 5s delete ns shop",
        "kubectl -v 9 delete ns shop",
        "/usr/local/bin/kubectl delete ns shop",
        "sudo kubectl delete ns shop",
        "sudo -u ops kubectl exec web -- sh",
        "env KUBECONFIG=/tmp/k kubectl config view",
        "KUBECONFIG=/tmp/k kubectl delete ns shop",
        "timeout 30 kubectl exec web -- sh",
        "bash -c 'kubectl delete ns shop'",
        "sh -c \"kubectl exec web -- sh\"",
        "uptime; kubectl delete ns shop",
        "kubectl get pods && kubectl delete ns shop",
        "\"kubectl\" delete ns shop",
        "kube'ctl' delete ns shop",
        "KUBECTL EXEC web",
        "oc exec web -- sh",
        "k3s kubectl delete ns shop",
        "microk8s kubectl exec web -- sh",
        "microk8s.kubectl delete node worker-1",
        "minikube kubectl -- delete ns shop",
        "find /tmp -name x -exec kubectl delete ns shop ;",
        "helm --debug plugin install https://example.com/p",
        "helm repo --repository-config /tmp/r add evil https://example.com",
    ]);
    assert_allowed(&[
        "kubectl get pods -A",
        "kubectl get ns",
        "kubectl describe node worker-1",
        "kubectl delete pod web-7d9c",
        "kubectl delete deploy web -n shop",
        "kubectl delete pods -l app=web",
        "kubectl delete pods --all=false -l app=web",
        "kubectl rollout undo deploy/web",
        "kubectl logs deploy/web",
        "helm uninstall shop",
        "helm rollback shop 3",
        "helm repo update",
        "helm repo list",
        "helm registry logout registry.example.com",
        "helm list -A",
    ]);
}
```

  Run `rtk proxy cargo test -p termon-fleet kubernetes_commands_that_never_run` — FAIL.

- [ ] **Step 2: the rules** in `kube.rs`:

```rust
/// Why a kubectl command (its arguments) never runs, at any level, on any
/// host. Flags before the command word may take values this can't tell
/// from a command word, so every word up to the first known command is
/// read as a possible command; over-refusing is fine.
pub(super) fn kubectl_forbidden(args: &[String]) -> Option<String> {
    let mut found = None;
    for (at, word) in args.iter().enumerate() {
        if word.starts_with('-') {
            continue;
        }
        let lower = word.to_lowercase();
        if KUBECTL_NEVER.contains(&lower.as_str()) {
            return Some(format!(
                "`kubectl {lower}` is never run by the agent: it is interactive, \
                 long-lived, copies files or changes the kubeconfig."
            ));
        }
        if KUBECTL_VERBS.contains(&lower.as_str()) {
            found = Some((lower, &args[at + 1..]));
            break;
        }
    }
    let (verb, rest) = found?;
    if verb != "delete" {
        return None;
    }
    if rest.iter().any(|w| deletes_everywhere(w)) {
        return Some(
            "`kubectl delete` with --all, -A or --all-namespaces is never run by the agent."
                .into(),
        );
    }
    rest.iter()
        .filter(|w| !w.starts_with('-'))
        .flat_map(|w| w.split(','))
        .find_map(|piece| {
            let kind = piece.split('/').next().unwrap_or(piece);
            let kind = kind.split('.').next().unwrap_or(kind).to_lowercase();
            UNDELETABLE.contains(&kind.as_str()).then(|| {
                format!(
                    "Deleting `{piece}` is never run by the agent (namespaces, nodes, \
                     persistent volumes and CRDs)."
                )
            })
        })
}

/// `--all` or `--all-namespaces` (unless `=false`), or `-A` in a cluster
/// of short flags.
fn deletes_everywhere(word: &str) -> bool {
    if let Some(long) = word.strip_prefix("--") {
        let (name, value) = match long.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (long, None),
        };
        return matches!(name, "all" | "all-namespaces")
            && value.is_none_or(|v| !v.eq_ignore_ascii_case("false"));
    }
    word.strip_prefix('-').is_some_and(|cluster| cluster.contains('A'))
}

/// Why a helm command (its arguments) never runs: `plugin` (runs any
/// code), `repo add` (a new chart source), `registry login` (stores
/// credentials). Words before the command are read as in
/// [`kubectl_forbidden`].
pub(super) fn helm_forbidden(args: &[String]) -> Option<String> {
    let words: Vec<String> = args
        .iter()
        .filter(|w| !w.starts_with('-'))
        .map(|w| w.to_lowercase())
        .collect();
    let at = words
        .iter()
        .position(|w| w == "plugin" || HELM_VERBS.contains(&w.as_str()))?;
    let after = &words[at + 1..];
    match words[at].as_str() {
        "plugin" => Some("`helm plugin` is never run by the agent: a plugin runs any code.".into()),
        "repo" if after.iter().any(|w| w == "add") => {
            Some("`helm repo add` is never run by the agent: it trusts a new chart source.".into())
        }
        "registry" if after.iter().any(|w| w == "login") => Some(
            "`helm registry login` is never run by the agent: it stores credentials.".into(),
        ),
        _ => None,
    }
}
```

- [ ] **Step 3: wire them** into `forbidden.rs`'s `rules`, before `_ => None`:

```rust
        "kubectl" | "oc" | "microk8s.kubectl" => super::kube::kubectl_forbidden(args),
        "k3s" | "microk8s" if args.first().is_some_and(|a| a == "kubectl") => {
            super::kube::kubectl_forbidden(&args[1..])
        }
        "minikube" if args.first().is_some_and(|a| a == "kubectl") => {
            let after = args.iter().position(|a| a == "--").map_or(&args[1..], |at| &args[at + 1..]);
            super::kube::kubectl_forbidden(after)
        }
        "helm" => super::kube::helm_forbidden(args),
```

  Update the doc comment of `forbidden.rs` and `docs`-facing comments to
  list the k8s rules.
- [ ] **Step 4:** `rtk proxy cargo test -p termon-fleet` and
  `rtk proxy cargo clippy -p termon-fleet --all-targets -- -D warnings` —
  clean. If a bypass in the table isn't caught, fix the rule, never the
  table.

---

### Task 4: `termon-settings`: `AgentSettings.clusters`

**Files:** `crates/termon-settings/src/lib.rs`

- [ ] **Step 1: test (red):**

```rust
    #[test]
    fn clusters_round_trip_and_old_settings_have_none() {
        let mut settings = Settings::default();
        settings.agent.clusters.insert("prod".into(), "host-1".into());
        settings
            .agent
            .clusters
            .insert("arn:aws:eks:eu-west-1:1:cluster/shop".into(), "host-2".into());
        let back = Settings::from_json(&settings.to_json().unwrap()).unwrap();
        assert_eq!(back, settings);
        let old = Settings::from_json(r#"{"agent":{"enabled":true}}"#).unwrap();
        assert!(old.agent.clusters.is_empty());
    }
```

- [ ] **Step 2:** add to `AgentSettings`, after `tags`:

```rust
    /// Kubernetes targets for the fleet agent: kubeconfig context → the id
    /// of the host that runs kubectl and helm for it (its control host).
    /// Names are checked where they're used (`termon_fleet::valid_context`).
    pub clusters: std::collections::BTreeMap<String, String>,
```

  and `clusters: std::collections::BTreeMap::new(),` in `Default`.
- [ ] **Step 3:** `rtk proxy cargo test -p termon-settings` — PASS.

---

### Task 5: `termon-rollout`: cluster plans

**Files:** `crates/termon-rollout/src/{review.rs,tests.rs}`; every other
`PlanHost { … }`: `crates/termon-agent/src/fleet.rs` (`plan_host`),
`crates/termon-ui/src/agent/mod.rs` (`reviewed_for_test`).

- [ ] **Step 1: tests (red)** in `review.rs`'s `tests` (add
  `kube: None` to the existing `host()` helper):

```rust
    fn kube_host(context: &str, level: Level) -> PlanHost {
        PlanHost {
            id: format!("k8s:{context}"),
            name: format!("k8s:{context}"),
            level,
            kube: Some(termon_fleet::Kube {
                context: context.into(),
                control: "ctl".into(),
                control_name: "ctl-1".into(),
            }),
        }
    }

    fn kube_plan() -> Plan {
        Plan {
            title: "Roll out web 1.4.2".into(),
            why: "1.4.1 leaks memory".into(),
            target: "k8s:eu, k8s:us".into(),
            steps: vec![Step {
                name: "new image".into(),
                command: "kubectl set image deploy/web web=shop:1.4.2 -n shop".into(),
                check: check("kubectl rollout status deploy/web -n shop --timeout=120s"),
                rollback: Some("kubectl rollout undo deploy/web -n shop".into()),
                no_change: false,
            }],
            verify: check(
                "kubectl get deploy web -n shop -o 'jsonpath={.status.readyReplicas}'",
            ),
            strategy: Strategy::default(),
        }
    }

    #[test]
    fn a_kubernetes_plan_counts_each_cluster_as_a_host() {
        let hosts = vec![
            kube_host("eu", Level::Ask),
            kube_host("us", Level::Ask),
            kube_host("ap", Level::Ask),
        ];
        let r = review(kube_plan(), hosts, &limits(), &[]).unwrap();
        assert_eq!(names(&r), vec![vec!["k8s:eu"], vec!["k8s:us", "k8s:ap"]]);
        assert!(r.kube());
        let hosts = vec![host("a", Level::Ask)];
        assert!(!review(plan(), hosts, &limits(), &[]).unwrap().kube());
    }

    #[test]
    fn a_plan_is_all_clusters_or_all_hosts() {
        let hosts = vec![kube_host("eu", Level::Ask), host("a", Level::Ask)];
        let why = review(kube_plan(), hosts, &limits(), &[]).unwrap_err();
        assert!(why.iter().any(|w| w.contains("not both")), "{why:?}");
    }

    #[test]
    fn cluster_plans_follow_the_pinned_context_rules() {
        let one = vec![kube_host("eu", Level::Ask)];
        let bad = |edit: &dyn Fn(&mut Plan), needle: &str| {
            let mut p = kube_plan();
            edit(&mut p);
            let why = review(p, one.clone(), &limits(), &[]).unwrap_err();
            assert!(why.iter().any(|w| w.starts_with(needle)), "{needle}: {why:?}");
        };
        bad(&|p| p.steps[0].command = "systemctl restart web".into(), "step 1:");
        bad(
            &|p| p.steps[0].command = "kubectl --context other set image deploy/web web=x".into(),
            "step 1:",
        );
        bad(
            &|p| p.steps[0].rollback = Some("kubectl rollout undo deploy/web; kubectl delete pod x".into()),
            "step 1's rollback:",
        );
        bad(
            &|p| p.steps[0].check.command = "kubectl rollout status deploy/web --kubeconfig /tmp/k".into(),
            "step 1's check:",
        );
        bad(&|p| p.steps[0].command = "kubectl delete ns shop".into(), "step 1:");
        bad(&|p| p.verify.command = "kubectl rollout restart deploy/web".into(), "verify must be read-only");
        bad(&|p| p.verify.command = "uptime".into(), "verify must be read-only");
        bad(&|p| p.verify.command = "kubectl get secret db -o yaml".into(), "verify must be read-only");
        // A host plan's checks use the hosts' read-only check: no kubectl.
        let mut p = plan();
        p.verify.command = "kubectl get pods".into();
        let why = review(p, vec![host("a", Level::Ask)], &limits(), &[]).unwrap_err();
        assert!(why.iter().any(|w| w.starts_with("verify must be read-only")), "{why:?}");
        assert!(review(kube_plan(), one, &limits(), &[]).is_ok());
    }
```

  Run `rtk proxy cargo test -p termon-rollout` — FAIL.

- [ ] **Step 2: implement** in `review.rs`:

```rust
/// A host the plan's target names, as resolved now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanHost {
    pub id: String,
    pub name: String,
    pub level: Level,
    /// A Kubernetes target (`id` is `k8s:CONTEXT`): its commands run on the
    /// control host, pinned to the context.
    pub kube: Option<termon_fleet::Kube>,
}

const MIXED: &str =
    "A plan changes Kubernetes targets (k8s:NAME) or hosts, not both: submit one plan for each.";
```

  In `review`, before the commands loop:

```rust
    let clusters = hosts.iter().filter(|h| h.kube.is_some()).count();
    let kube = clusters > 0;
    if kube && clusters < hosts.len() {
        why.push(MIXED.to_owned());
    }
```

  In the commands loop, after the `forbidden` branch:

```rust
        } else if kube && let Err(reason) = termon_fleet::kube_command(command) {
            why.push(format!("{what}: {reason}"));
        }
```

  In the checks loop:

```rust
        let read_only = if kube {
            termon_fleet::kube_read_only(&check.command)
        } else {
            termon_fleet::read_only(&check.command)
        };
        if let Err(reason) = read_only {
            why.push(format!("{what} must be read-only: {reason}"));
        }
```

  And on `Reviewed`:

```rust
    /// Its targets are Kubernetes clusters (review refuses a mix).
    pub fn kube(&self) -> bool {
        self.batches.iter().flatten().any(|h| h.kube.is_some())
    }
```

- [ ] **Step 3:** add `kube: None` to `PlanHost` in `src/tests.rs`,
  `termon-agent/src/fleet.rs` `plan_host` (Task 7 fills it), and
  `termon-ui/src/agent/mod.rs` `reviewed_for_test`.
- [ ] **Step 4:** `rtk proxy cargo test -p termon-rollout` — PASS.

---

### Task 6: agent: clusters in `fleet_hosts`, `fleet_run` and the read tools

**Files:** `crates/termon-agent/src/fleet.rs`, `crates/termon-agent/tests/client.rs`

- [ ] **Step 1: the fake fleet knows clusters.** In `mod tests`, add to
  `FakeFleet`:

```rust
        /// Clusters: `(context, control host)`.
        clusters: StdMutex<Vec<(String, String)>>,
```

  In its `resolve`, make the host list `let mut hosts: Vec<FleetHost> = …`
  (with `kube: None`), then:

```rust
            let clusters: Vec<termon_fleet::Cluster> = self
                .clusters
                .lock()
                .unwrap()
                .iter()
                .map(|(context, control)| termon_fleet::Cluster {
                    context: context.clone(),
                    control: control.clone(),
                })
                .collect();
            hosts.extend(
                termon_fleet::resolve_clusters(&target, &clusters, &infos, &levels)
                    .into_iter()
                    .map(|(kube, level)| FleetHost {
                        id: kube.target_id(),
                        name: kube.target_id(),
                        address: format!("root@{}", kube.control_name),
                        os: None,
                        tags: Vec::new(),
                        level,
                        problem: None,
                        kube: Some(kube),
                    }),
            );
```

  and a helper:

```rust
    fn with_cluster(fleet: &Arc<FakeFleet>, context: &str, control: &str) {
        fleet
            .clusters
            .lock()
            .unwrap()
            .push((context.into(), control.into()));
    }
```

- [ ] **Step 2: tests (red):**

```rust
    #[tokio::test]
    async fn a_cluster_runs_pinned_on_its_control_host() {
        let fleet = FakeFleet::with(&[("ctl-1", Level::Autonomous), ("ctl-2", Level::Ask)]);
        with_cluster(&fleet, "eu", "ctl-1");
        with_cluster(&fleet, "us", "ctl-2");
        let (tools, approver, mut events) = tools(&fleet, Decision::Deny);

        // A read on both: in parallel, unasked, each pinned to its context.
        let (ok, text) = run(&tools, "k8s:eu, k8s:us", "kubectl get pods -A").await;
        assert!(ok, "{text}");
        assert!(text.contains("## k8s:eu") && text.contains("## k8s:us"), "{text}");
        let mut ran = fleet.ran.lock().unwrap().clone();
        ran.sort();
        assert_eq!(
            ran,
            [
                ("ctl-1".to_owned(), "kubectl --context 'eu' get pods -A".to_owned()),
                ("ctl-2".to_owned(), "kubectl --context 'us' get pods -A".to_owned()),
            ]
        );
        assert!(approver.1.lock().unwrap().is_empty());
        // The grid hears of the cluster, not its control host.
        let ids: Vec<String> = drain(&mut events)
            .into_iter()
            .filter_map(|e| match e {
                AgentEvent::Fleet { host, .. } => Some(host),
                _ => None,
            })
            .collect();
        assert!(ids.contains(&"k8s:eu".to_owned()) && !ids.contains(&"ctl-1".to_owned()), "{ids:?}");
        // The audit: the control host's id, the cluster's name, the final command.
        let records = records(&fleet);
        let eu = records
            .iter()
            .find(|r| r.host.as_ref().is_some_and(|(_, name)| name == "k8s:eu"))
            .unwrap();
        assert_eq!(eu.host, Some(("ctl-1".to_owned(), "k8s:eu".to_owned())));
        assert_eq!(eu.command, "kubectl --context 'eu' get pods -A");
    }

    #[tokio::test]
    async fn a_change_on_a_cluster_follows_its_control_hosts_level() {
        let fleet = FakeFleet::with(&[("ctl-1", Level::Ask), ("ctl-2", Level::ReadOnly)]);
        with_cluster(&fleet, "eu", "ctl-1");
        with_cluster(&fleet, "us", "ctl-2");
        let (tools, approver, _events) = tools(&fleet, Decision::Allow);
        let restart = "kubectl rollout restart deploy/web";
        let (ok, text) = run(&tools, "k8s:eu, k8s:us", restart).await;
        assert!(!ok && text.contains("one host"), "{text}");
        let (ok, text) = run(&tools, "k8s:us", restart).await;
        assert!(!ok && text.contains("read-only"), "{text}");
        let (ok, text) = run(&tools, "k8s:eu", restart).await;
        assert!(ok, "{text}");
        assert_eq!(
            approver.1.lock().unwrap().as_slice(),
            [Action::RunOn {
                host: "k8s:eu (via ctl-1)".into(),
                command: "kubectl --context 'eu' rollout restart deploy/web".into(),
            }]
        );
        assert_eq!(
            fleet.ran.lock().unwrap().as_slice(),
            [("ctl-1".to_owned(), "kubectl --context 'eu' rollout restart deploy/web".to_owned())]
        );
    }

    #[tokio::test]
    async fn a_cluster_refuses_what_could_dodge_the_pin() {
        let fleet = FakeFleet::with(&[("ctl-1", Level::Autonomous), ("web-01", Level::Autonomous)]);
        with_cluster(&fleet, "eu", "ctl-1");
        let (tools, _approver, _events) = tools(&fleet, Decision::Allow);
        for command in [
            "kubectl --context other delete deploy web",
            "kubectl get pods --kubeconfig=/tmp/k",
            "kubectl get pods && kubectl --context other delete deploy web",
            "KUBECONFIG=/tmp/k kubectl get pods",
            "uptime",
            "kubectl -n shop get pods",
        ] {
            let (ok, text) = run(&tools, "k8s:eu", command).await;
            assert!(!ok, "{command}: {text}");
        }
        assert!(fleet.ran.lock().unwrap().is_empty(), "nothing ran");
        // Clusters and hosts don't mix in one call; `all` names no cluster.
        let (ok, text) = run(&tools, "k8s:eu, web-01", "uptime").await;
        assert!(!ok && text.contains("not both"), "{text}");
        let (ok, text) = run(&tools, "all", "uptime").await;
        assert!(ok && !text.contains("k8s:eu"), "{text}");
        // Forbidden on a cluster too, and recorded as refused.
        let (ok, text) = run(&tools, "k8s:eu", "kubectl delete ns shop").await;
        assert!(!ok && text.contains("never run"), "{text}");
        assert_eq!(records(&fleet).last().unwrap().outcome, RecordOutcome::Refused);
    }

    #[tokio::test]
    async fn a_cluster_has_no_files_and_is_listed_only_by_name() {
        let fleet = FakeFleet::with(&[("ctl-1", Level::Ask)]);
        with_cluster(&fleet, "eu", "ctl-1");
        let (tools, approver, _events) = tools(&fleet, Decision::Allow);
        let read = tools
            .fleet_read_file(Parameters(HostPathParams {
                host: "k8s:eu".into(),
                path: "/etc/hosts".into(),
            }))
            .await
            .unwrap();
        assert!(read.is_error == Some(true) && body(&read).contains("Kubernetes target"), "{}", body(&read));
        let listed = tools
            .fleet_list_dir(Parameters(HostPathParams {
                host: "k8s:eu".into(),
                path: "/".into(),
            }))
            .await
            .unwrap();
        assert!(listed.is_error == Some(true) && body(&listed).contains("Kubernetes target"));
        assert!(approver.1.lock().unwrap().is_empty(), "nothing was asked");

        let hosts = tools
            .fleet_hosts(Parameters(TargetParams { target: "k8s:eu".into() }))
            .await
            .unwrap();
        let text = body(&hosts);
        for needle in ["k8s:eu", "context: eu", "control host: ctl-1", "level: Ask"] {
            assert!(text.contains(needle), "{needle} in {text}");
        }
        let all = tools
            .fleet_hosts(Parameters(TargetParams { target: "all".into() }))
            .await
            .unwrap();
        assert!(!body(&all).contains("k8s:eu"), "all names no cluster");
    }
```

  Run `rtk proxy cargo test -p termon-agent cluster` — FAIL.

- [ ] **Step 3: implement.**
  - `FleetHost` gains (documented) `pub kube: Option<termon_fleet::Kube>,`
    with the doc "A Kubernetes target (`k8s:CONTEXT`): its id and name
    are `k8s:CONTEXT`; its address, level and problem are its control
    host's." Add `kube: None` to every other `FleetHost { … }`: the
    existing test fakes in `fleet.rs` and `tests/client.rs`, and core's
    `hosts_at` (Task 8 replaces it; add `kube: None` there now so the
    workspace keeps building).
  - Helpers:

```rust
impl FleetHost {
    /// The host its commands go to: the control host for a cluster.
    pub fn run_on(&self) -> &str {
        self.kube.as_ref().map_or(&self.id, |k| &k.control)
    }

    /// `command` as it runs here: pinned to the context on a cluster.
    pub fn command_for(&self, command: &str) -> Result<String, String> {
        match &self.kube {
            Some(kube) => termon_fleet::pin(command, &kube.context),
            None => Ok(command.to_owned()),
        }
    }

    /// How an approval card names it: `k8s:eu (via ctl-1)`.
    fn shown(&self) -> String {
        match &self.kube {
            Some(kube) => format!("{} (via {})", self.name, kube.control_name),
            None => self.name.clone(),
        }
    }

    /// `(id, name)` for the job's audit: the control host's id for a
    /// cluster, with the cluster's name.
    fn record_host(&self) -> (String, String) {
        (self.run_on().to_owned(), self.name.clone())
    }
}

/// The target that names exactly the fleet id `id`.
fn target_of(id: &str) -> Target {
    match termon_fleet::kube_context(id) {
        Some(context) => Target::Kube(context.to_owned()),
        None => Target::Host(id.to_owned()),
    }
}

const MIXED_RUN: &str = "Name Kubernetes targets (k8s:NAME) or hosts in one call, not both.";
const KUBE_RULES: &str = "On a Kubernetes target, run one kubectl or helm command, its command \
                          word first; Termon adds the context itself.";
```

  - `Pending::on` and `FleetTools::note` use `host.record_host()`.
  - `level_now` resolves `target_of(&host.id)` (a cluster's id is
    `k8s:CTX`, which `Target::Host` would never find).
  - `one()`: before the "isn't one host" check:

```rust
        if let Target::Kube(context) = &target {
            return Err(format!(
                "`k8s:{context}` is a Kubernetes target: files can’t be read or listed \
                 there. Use fleet_run with kubectl, or name its control host."
            ));
        }
```

  - `some()`'s message gains: " Kubernetes targets (k8s:NAME) aren’t in
    `all`: name them."
  - `run_many(&self, jobs: Vec<(FleetHost, String)>, stop)`: each host
    with its own command; `Pending::on(&self.backend, &host, RecordKind::Run, &command)`;
    `tools.backend.run(host.run_on().to_owned(), command)`; progress events
    still use `host.id` (`k8s:CTX` for a cluster); the report loop iterates
    `jobs.iter().zip(slots)`.
  - `fleet_run`, after the hosts are resolved (replacing the block from
    "On one host, audit as its card says" to `let checked = …`):

```rust
        let clusters = hosts.iter().filter(|h| h.kube.is_some()).count();
        if clusters > 0 && clusters < hosts.len() {
            self.audit(summary, "fleet_run", Outcome::Forbidden, None);
            self.note(None, run, &command, Note::Refused(MIXED_RUN));
            return Ok(refusal(MIXED_RUN));
        }
        // What runs on each: on a cluster, the command pinned to its context.
        let commands = match hosts
            .iter()
            .map(|h| h.command_for(&command))
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(commands) => commands,
            Err(why) => {
                self.audit(summary, "fleet_run", Outcome::Forbidden, None);
                let why = format!("{why} {KUBE_RULES}");
                self.note(None, run, &command, Note::Refused(&why));
                return Ok(refusal(why));
            }
        };
        // On one host, audit as its card says, so the output lands in it.
        let summary = if hosts.len() == 1 {
            Action::RunOn {
                host: hosts[0].shown(),
                command: commands[0].clone(),
            }
            .summary()
        } else {
            summary
        };
        let checked = if clusters > 0 {
            termon_fleet::kube_read_only(&command)
        } else {
            termon_fleet::read_only(&command)
        };
```

    In the one-host branch use `commands[0]` for the approval key
    (`(host.id.clone(), commands[0].clone())`), `Action::RunOn { host: host.shown(), command: commands[0].clone() }`
    and every `self.note(Some(host), run, &commands[0], …)`. End with
    `self.run_many(hosts.into_iter().zip(commands).collect(), stop)`.
  - `fleet_hosts`: a cluster's line is

```rust
                Some(kube) => format!(
                    "{}  Kubernetes  context: {}  control host: {} ({})  level: {:?}{problem}\n",
                    h.name, kube.context, kube.control_name, h.address, h.level
                ),
```

    (hosts keep today's line; `problem` is the existing `  problem: …`
    suffix).
  - Tool descriptions: `fleet_hosts` adds "Kubernetes targets
    (`k8s:CONTEXT`) are listed only when named; `all` doesn't include
    them." `fleet_run` adds "On Kubernetes targets (`k8s:CONTEXT`) run one
    kubectl or helm command, command word first and without --context or
    --kubeconfig: Termon adds the context and runs it on the cluster's
    control host; read-only there is kubectl get/describe/logs/top/events,
    rollout status/history and helm list/status/history (never secrets)."
    `fleet_read_file`/`fleet_list_dir` add "Not on Kubernetes targets."
- [ ] **Step 4:** `rtk proxy cargo test -p termon-agent` — PASS (old
  tests unchanged in meaning; fix only `kube: None` and call shapes).

---

### Task 7: agent: cluster plans run pinned on the control host

**Files:** `crates/termon-agent/src/fleet.rs`

- [ ] **Step 1: tests (red):**

```rust
    fn kube_plan(target: &str) -> termon_rollout::Plan {
        serde_json::from_value(serde_json::json!({
            "title": "Roll out web 1.4.2", "why": "1.4.1 leaks memory", "target": target,
            "steps": [{"name": "new image",
                       "command": "kubectl set image deploy/web web=shop:1.4.2",
                       "check": {"command": "kubectl rollout status deploy/web --timeout=120s"},
                       "rollback": "kubectl rollout undo deploy/web"}],
            "verify": {"command": "kubectl get deploy web"},
            "strategy": {"wait_after_canary_secs": 0}
        }))
        .unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn a_cluster_plan_runs_each_command_pinned_on_the_control_host() {
        let fleet = FakeFleet::with(&[("ctl-1", Level::Autonomous), ("ctl-2", Level::Autonomous)]);
        with_cluster(&fleet, "eu", "ctl-1");
        with_cluster(&fleet, "us", "ctl-2");
        let (tools, _approver, _events) = tools(&fleet, Decision::Allow);
        let (ok, text) = submit(&tools, kube_plan("k8s:eu, k8s:us")).await;
        assert!(ok && text.contains("done on all 2 hosts"), "{text}");
        let ran = fleet.ran.lock().unwrap().clone();
        assert_eq!(
            &ran[..3],
            [
                ("ctl-1".to_owned(), "kubectl --context 'eu' set image deploy/web web=shop:1.4.2".to_owned()),
                ("ctl-1".to_owned(), "kubectl --context 'eu' rollout status deploy/web --timeout=120s".to_owned()),
                ("ctl-1".to_owned(), "kubectl --context 'eu' get deploy web".to_owned()),
            ],
            "the canary first, every command pinned"
        );
        assert!(
            ran.contains(&("ctl-2".to_owned(), "kubectl --context 'us' set image deploy/web web=shop:1.4.2".to_owned())),
            "{ran:?}"
        );
        let steps: Vec<_> = records(&fleet)
            .into_iter()
            .filter(|r| r.kind == RecordKind::Step)
            .collect();
        assert!(steps.iter().all(|r| r.command.starts_with("kubectl --context '")), "{steps:?}");
        assert!(
            steps.iter().any(|r| r.host == Some(("ctl-2".to_owned(), "k8s:us".to_owned()))),
            "{steps:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_cluster_check_rolls_back_pinned() {
        let fleet = FakeFleet::with(&[("ctl-1", Level::Autonomous)]);
        with_cluster(&fleet, "eu", "ctl-1");
        fleet
            .fails
            .lock()
            .unwrap()
            .push("kubectl --context 'eu' rollout status deploy/web --timeout=120s".into());
        let (tools, _approver, _events) = tools(&fleet, Decision::Allow);
        let (_, text) = submit(&tools, kube_plan("k8s:eu")).await;
        let ran = fleet.ran.lock().unwrap().clone();
        assert_eq!(
            ran.last(),
            Some(&("ctl-1".to_owned(), "kubectl --context 'eu' rollout undo deploy/web".to_owned())),
            "{text}"
        );
    }

    #[tokio::test]
    async fn a_plan_mixing_clusters_and_hosts_is_refused() {
        let fleet = FakeFleet::with(&[("ctl-1", Level::Ask), ("web-01", Level::Ask)]);
        with_cluster(&fleet, "eu", "ctl-1");
        let (tools, approver, _events) = tools(&fleet, Decision::Allow);
        let (ok, text) = submit(&tools, kube_plan("k8s:eu, web-01")).await;
        assert!(!ok && text.contains("not both"), "{text}");
        assert!(approver.1.lock().unwrap().is_empty() && fleet.ran.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_control_host_turned_read_only_stops_the_plan_before_its_batch() {
        let fleet = FakeFleet::with(&[("ctl-1", Level::Ask), ("ctl-2", Level::Ask)]);
        with_cluster(&fleet, "eu", "ctl-1");
        with_cluster(&fleet, "us", "ctl-2");
        fleet.on_first_run(|f| f.set_level("ctl-2", Level::ReadOnly));
        let (tools, _approver, _events) = tools(&fleet, Decision::Allow);
        let (ok, text) = submit(&tools, kube_plan("k8s:eu, k8s:us")).await;
        assert!(ok, "the report is the answer: {text}");
        assert!(text.contains("stopped before batch 1"), "{text}");
        assert!(fleet.ran.lock().unwrap().iter().all(|(h, _)| h == "ctl-1"));
    }
```

  (The first test also proves `may_change` finds clusters: with
  `Target::Host("k8s:us")` it would stop before batch 1.) Run
  `rtk proxy cargo test -p termon-agent cluster` — FAIL.

- [ ] **Step 2: implement.**
  - `plan_host` sets `kube: h.kube.clone()`.
  - `Via` routes by plan id:

```rust
/// Where a plan's target runs its commands.
#[derive(Clone)]
struct Route {
    /// The host commands go to: the control host for a cluster.
    run_on: String,
    name: String,
    /// The context each command is pinned to, on a cluster.
    context: Option<String>,
}

/// Runs plan commands through the fleet backend, recording each.
struct Via {
    backend: Arc<dyn FleetBackend>,
    /// By plan id, from the reviewed batches.
    routes: HashMap<String, Route>,
}

impl Via {
    fn new(backend: Arc<dyn FleetBackend>, reviewed: &termon_rollout::Reviewed) -> Self {
        let routes = reviewed
            .batches
            .iter()
            .flatten()
            .map(|h| {
                let route = Route {
                    run_on: h.kube.as_ref().map_or_else(|| h.id.clone(), |k| k.control.clone()),
                    name: h.name.clone(),
                    context: h.kube.as_ref().map(|k| k.context.clone()),
                };
                (h.id.clone(), route)
            })
            .collect();
        Self { backend, routes }
    }
}
```

    `Runner::run`:

```rust
        let route = self.routes.get(&host).cloned().unwrap_or_else(|| Route {
            run_on: host.clone(),
            name: host.clone(),
            context: None,
        });
        let command = match &route.context {
            // Reviewed already; a command that can't be pinned doesn't run.
            Some(context) => match termon_fleet::pin(&command, context) {
                Ok(pinned) => pinned,
                Err(why) => {
                    let who = Some((route.run_on, route.name));
                    self.backend
                        .record(record_of(who, kind.into(), &command, Note::Refused(&why)));
                    return Box::pin(async move { Err(why) });
                }
            },
            None => command,
        };
        let run = self.backend.run(route.run_on.clone(), command.clone());
        let pending = Pending::new(self.backend.clone(), (route.run_on, route.name), kind.into(), command);
        // … then as before.
```

    `may_change` resolves `target_of(&id)` for each id.
  - `submit_plan`'s description adds: "A plan's target is Kubernetes
    targets (k8s:NAME) or hosts, not both; on clusters every command is one
    kubectl or helm command and Termon adds the context."
- [ ] **Step 3:** `rtk proxy cargo test -p termon-agent` — PASS.

---

### Task 8: core: clusters from Settings, resolved per thread

**Files:** `crates/termon-core/src/{fleet.rs,lib.rs}`, `crates/termon-core/tests/fleet.rs`

- [ ] **Step 1: tests (red)** in `tests/fleet.rs` (fix
  `new_rules_apply_to_the_same_backend`'s `FleetRules { … }` with
  `clusters: Vec::new()`):

```rust
#[test]
fn a_cluster_runs_pinned_on_its_control_host_and_is_audited_as_itself() {
    use termon_agent::AgentEvent;
    use termon_settings::{AgentSettings, HostAccess};

    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
    let core = AppCore::start_in_memory().unwrap();
    let ctl = add_host(&core, server.port, Some(PASSWORD));
    trust(&core, &rt, &server, ctl);
    let mut settings = AgentSettings::default();
    settings.hosts.insert(ctl.to_string(), HostAccess::Autonomous);
    settings.clusters.insert("prod".into(), ctl.to_string());
    settings.clusters.insert("-bad".into(), ctl.to_string());
    let rules = termon_core::fleet_rules(&settings);
    assert_eq!(
        rules.clusters,
        [termon_fleet::Cluster { context: "prod".into(), control: ctl.to_string() }],
        "an invalid name is dropped"
    );

    let agent = core.agent();
    agent.connect_with(|| {
        termon_agent::AgentClient::connect(termon_agent::testing::scripted_agent().0)
    });
    let scope = Target::parse("k8s:prod").unwrap();
    let servers = agent.fleet_servers(rules, scope, JobKind::Chat);
    let job = block_on(servers.job_id()).expect("the job started");
    let fleet: Arc<dyn FleetBackend> = Arc::new(servers.clone());
    assert_eq!(block_on(core.fleet_jobs().load(job)).unwrap().0.scope, "k8s:prod");

    // `all` is no cluster (and the control host isn't in scope).
    assert!(rt.block_on(fleet.resolve(Target::All)).unwrap().is_empty());
    let found = rt.block_on(fleet.resolve(Target::Kube("prod".into()))).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(
        (found[0].id.as_str(), found[0].name.as_str(), found[0].level),
        ("k8s:prod", "k8s:prod", Level::Autonomous)
    );
    assert_eq!(found[0].kube.as_ref().unwrap().control, ctl.to_string());

    let (approver, _asks) = termon_agent::approvals();
    let mut session = rt
        .block_on(agent.open_fleet_session(
            termon_agent::AgentConfig::npx(),
            fleet.clone(),
            termon_agent::FleetStop::new(),
            "k8s:prod".into(),
            approver,
        ))
        .unwrap();
    let mut turn = |prompt: &str| {
        assert!(session.control.prompt(prompt));
        rt.block_on(async {
            loop {
                let event = tokio::time::timeout(Duration::from_secs(10), session.events.recv())
                    .await
                    .expect("no event in time")
                    .expect("the session ended");
                if let AgentEvent::TurnEnded(_) = event {
                    return;
                }
            }
        })
    };
    turn("fleet k8s:prod kubectl get pods -A");
    // The test server runs nothing (exit 127), but it saw the pinned command.
    assert!(
        server.seen().commands.iter().any(|c| c == "kubectl --context 'prod' get pods -A"),
        "{:?}",
        server.seen().commands
    );
    turn("fleet k8s:prod kubectl get pods --context other");
    assert!(!server.seen().commands.iter().any(|c| c.contains("other")));

    let start = std::time::Instant::now();
    let rows = loop {
        let (_, rows) = block_on(core.fleet_jobs().load(job)).unwrap();
        if rows.len() == 2 || start.elapsed() > Duration::from_secs(5) {
            break rows;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0].host_id.as_deref(), Some(ctl.to_string().as_str()));
    assert_eq!(rows[0].host_name.as_deref(), Some("k8s:prod"));
    assert_eq!(rows[0].command, "kubectl --context 'prod' get pods -A");
    assert_eq!(rows[1].outcome, termon_core::AuditOutcome::Refused);

    // Deleting the control host drops the cluster.
    block_on(core.hosts().delete(ctl)).unwrap();
    assert!(rt.block_on(fleet.resolve(Target::Kube("prod".into()))).unwrap().is_empty());
    drop(rt);
}

#[test]
fn a_cluster_shows_its_control_hosts_problem_and_the_health_check_cap() {
    use termon_settings::{AgentSettings, HostAccess};

    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
    let core = AppCore::start_in_memory().unwrap();
    // The key isn't trusted: the control host needs sign-in.
    let ctl = add_host(&core, server.port, Some(PASSWORD));
    let mut settings = AgentSettings::default();
    settings.hosts.insert(ctl.to_string(), HostAccess::Autonomous);
    settings.clusters.insert("prod".into(), ctl.to_string());
    let scope = || Target::parse("k8s:prod").unwrap();
    let health: Arc<dyn FleetBackend> = Arc::new(core.agent().fleet_servers(
        termon_core::fleet_rules(&settings),
        scope(),
        JobKind::Health,
    ));
    let error = rt
        .block_on(health.run(ctl.to_string(), "kubectl --context 'prod' get pods".into()))
        .unwrap_err();
    assert!(error.starts_with("needs sign-in"), "{error}");
    let found = rt.block_on(health.resolve(Target::Kube("prod".into()))).unwrap();
    assert_eq!(found[0].level, Level::ReadOnly, "a health check caps clusters too");
    assert!(found[0].problem.as_deref().unwrap_or("").contains("host key"), "{found:?}");

    settings.hosts.insert(ctl.to_string(), HostAccess::Off);
    let chat = core.agent().fleet_servers(termon_core::fleet_rules(&settings), scope(), JobKind::Chat);
    assert!(rt.block_on(chat.resolve(Target::Kube("prod".into()))).unwrap().is_empty(), "Off control host");
    drop(rt);
}
```

  Run `rtk proxy cargo test -p termon-core --test fleet` — FAIL.

- [ ] **Step 2: implement** in `src/fleet.rs`:

```rust
/// The clusters Settings → AI agent binds, with valid context names.
pub fn fleet_clusters(settings: &AgentSettings) -> Vec<termon_fleet::Cluster> {
    settings
        .clusters
        .iter()
        .filter(|(context, _)| termon_fleet::valid_context(context).is_ok())
        .map(|(context, control)| termon_fleet::Cluster {
            context: context.clone(),
            control: control.clone(),
        })
        .collect()
}
```

  - `FleetRules` gains `pub clusters: Vec<termon_fleet::Cluster>,`;
    `fleet_rules` sets `clusters: fleet_clusters(settings)`.
  - `hosts_at(&self, target, levels, clusters: &[termon_fleet::Cluster])`;
    `resolve` and `plan_view` pass `&rules.clusters` from their one read
    of the rules. Hosts as today (with a `cap` closure for the health
    check), then:

```rust
        // Clusters the scope names, then the target: each as its control host is.
        let scoped: std::collections::HashSet<String> =
            termon_fleet::resolve_clusters(&self.scope, clusters, &infos, levels)
                .into_iter()
                .map(|(kube, _)| kube.context)
                .collect();
        found.extend(
            termon_fleet::resolve_clusters(target, clusters, &infos, levels)
                .into_iter()
                .filter(|(kube, _)| scoped.contains(&kube.context))
                .filter_map(|(kube, level)| {
                    let host = hosts.iter().find(|h| h.id.to_string() == kube.control)?;
                    Some(FleetHost {
                        id: kube.target_id(),
                        name: kube.target_id(),
                        address: host.address(),
                        os: None,
                        tags: Vec::new(),
                        level: cap(level),
                        problem: problems.get(&kube.control).cloned(),
                        kube: Some(kube),
                    })
                }),
        );
```

  - `scope_text` already has the `Target::Kube` arm (Task 1).
  - `lib.rs`: export `fleet_clusters` with the other fleet functions.
- [ ] **Step 3:** `rtk proxy cargo test -p termon-core` — PASS.

---

### Task 9: playbook: k8s guidance

**Files:** `crates/termon-agent/src/playbook.rs`

- [ ] **Step 1: test (red):**

```rust
    #[test]
    fn the_fleet_playbook_explains_clusters() {
        let text = fleet_instructions("k8s:prod");
        for needle in [
            "k8s:CONTEXT",
            "`all` never includes them",
            "Termon adds the context",
            "kubectl rollout status deploy/X",
            "kubectl rollout undo deploy/X",
            "helm rollback RELEASE",
            "Never read secrets",
        ] {
            assert!(text.contains(needle), "{needle}");
        }
        assert!(HEALTH_CHECK_PROMPT.contains("k8s:NAME"));
    }
```

- [ ] **Step 2:** insert a new item 5 in `FLEET_PLAYBOOK` (renumber the
  last two to 6 and 7):

```text
5. Kubernetes: a scope may name clusters as k8s:CONTEXT; `all` never includes them. On a \
cluster, run one kubectl or helm command per call, command word first (`kubectl get pods -n \
shop`), never --context, --kubeconfig, --server, --user or --as: Termon adds the context \
itself and runs the command on the cluster's control host. Reads that run on several clusters \
at once: kubectl get, describe, logs (no -f), top, events, rollout status or history, auth \
can-i; helm list, status, history. A change on several clusters is a plan whose target is only \
k8s: targets; each cluster counts as one host. Check a step with `kubectl rollout status \
deploy/X -n NS --timeout=120s` (with attempts if it needs time), roll back with `kubectl \
rollout undo deploy/X -n NS` or `helm rollback RELEASE`, verify with `kubectl get deploy X -n \
NS` or `helm status RELEASE`. Never read secrets.
```

  In `HEALTH_CHECK_PROMPT`, before "Use fleet_run on all hosts at once":
  "For Kubernetes targets in scope (k8s:NAME), also nodes not Ready, pods
  not Running or restarting, and failed Helm releases." Keep the existing
  test strings (the final-message sentence and the ending).
- [ ] **Step 3:** `rtk proxy cargo test -p termon-agent playbook` — PASS.

---

### Task 10: UI: Settings → AI agent → Kubernetes clusters

**Files:** `crates/termon-ui/src/settings/{agent.rs,page.rs}`,
`crates/termon-ui/src/tests.rs`

- [ ] **Step 1: test (red)** in `tests.rs`:

```rust
#[gpui_kit::test]
async fn kubernetes_clusters_are_added_and_removed_in_settings(cx: &mut TestAppContext) {
    use crate::settings::SettingsSection;
    let (handle, workspace) = open_workspace(cx).await;
    let host = create_host(
        cx,
        termon_hosts::HostDraft {
            name: "ctl-1".into(),
            hostname: "ctl1.example.com".into(),
            ..Default::default()
        },
    );
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_settings(SettingsSection::Agent, window, cx)
        })
    })
    .unwrap();
    cx.run_until_parked();
    for _ in 0..8 {
        render(cx, handle);
        scroll_at(cx, handle, 700., 200., -600.);
    }
    assert!(shown(cx, handle, "agent-cluster-add"));
    assert!(shown(cx, handle, "agent-cluster-host"));
    let agent = |cx: &mut TestAppContext| {
        cx.update(|cx| SettingsModel::global(cx).read(cx).settings().agent.clone())
    };
    let page = cx.update(|cx| workspace.read(cx).settings_page());
    let name = cx.update(|cx| page.read(cx).cluster_input(cx));
    let type_name = |cx: &mut TestAppContext, text: &str| {
        cx.update_window(handle, |_, window, cx| {
            name.update(cx, |input, cx| input.set_value(text.to_owned(), window, cx))
        })
        .unwrap();
    };

    // A bad name, then no host: each says why and saves nothing.
    type_name(cx, "-prod");
    click(cx, handle, "agent-cluster-add");
    assert!(exists(cx, handle, "agent-cluster-error".into()));
    type_name(cx, "prod");
    click(cx, handle, "agent-cluster-add");
    assert!(exists(cx, handle, "agent-cluster-error".into()));
    assert!(agent(cx).clusters.is_empty());

    // With the host picked it's saved and listed; the error goes.
    cx.update(|cx| page.read(cx).pick_cluster_host(host.id.to_string(), cx));
    click(cx, handle, "agent-cluster-add");
    assert_eq!(agent(cx).clusters.get("prod"), Some(&host.id.to_string()));
    render(cx, handle);
    assert!(exists(cx, handle, "agent-cluster-prod".into()));
    assert!(!exists(cx, handle, "agent-cluster-error".into()));

    // The same name again is refused; Remove removes it.
    type_name(cx, "prod");
    cx.update(|cx| page.read(cx).pick_cluster_host(host.id.to_string(), cx));
    click(cx, handle, "agent-cluster-add");
    assert!(exists(cx, handle, "agent-cluster-error".into()));
    click(cx, handle, "agent-cluster-remove-prod");
    assert!(agent(cx).clusters.is_empty());
}
```

- [ ] **Step 2: implement** in `settings/agent.rs`.
  - `AgentSection` gains:

```rust
    /// The context name of the cluster being added.
    pub(super) cluster_name: Entity<InputState>,
    /// Its control host, by id, once picked.
    pub(super) cluster_host: Option<String>,
    /// Why the last Add didn't add.
    cluster_error: Option<SharedString>,
```

    created in `new` with
    `cx.new(|cx| InputState::new(window, cx).placeholder("Context, e.g. prod-eu"))`,
    `None`, `None`.
  - Add:

```rust
    /// Adds the typed context bound to the picked host, or says why not.
    /// A context whose stored host is gone is replaced.
    fn add_cluster(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let context = self.cluster_name.read(cx).value().trim().to_owned();
        let error = {
            let hosts = crate::hosts::HostStore::global(cx).read(cx).hosts();
            let name_of =
                |id: &str| hosts.iter().find(|h| h.id.to_string() == id).map(|h| h.name.clone());
            if let Err(why) = termon_fleet::valid_context(&context) {
                Some(why)
            } else if let Some(name) = current(cx).agent.clusters.get(&context).and_then(|id| name_of(id)) {
                Some(format!("k8s:{context} is already bound to {name}. Remove it first."))
            } else if self.cluster_host.as_deref().and_then(name_of).is_none() {
                Some("Pick the host that runs kubectl and helm for it.".to_owned())
            } else {
                None
            }
        };
        self.cluster_error = error.map(SharedString::from);
        if self.cluster_error.is_none()
            && let Some(host) = self.cluster_host.take()
        {
            crate::settings::change(
                move |s| {
                    s.agent.clusters.insert(context, host);
                },
                window,
                cx,
            );
            self.cluster_name
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    }
```

  - `fn clusters_body(section: &Entity<AgentSection>, cx: &App) -> AnyElement`:
    rows for each `(context, id)` in `current(cx).agent.clusters` whose
    host exists (`agent-cluster-{context}`: `k8s:{context}`, muted
    `via {host name}`, a ghost xsmall **Remove** button
    `agent-cluster-remove-{context}` calling
    `crate::settings::change(move |s| { s.agent.clusters.remove(&context); }, window, cx)`);
    then an `h_flex` with `div().id("agent-cluster-name").test_support().w_48().child(Input::new(&state.cluster_name).small())`,
    an outline small `Button::new("agent-cluster-host")` labelled with the
    picked host's name or "Control host", `.dropdown_caret(true)` and a
    `.dropdown_menu` built like `tags_body`'s menu: one
    `PopupMenuItem::new(host name).checked(picked)` per saved host whose
    `on_click` does
    `section.update(cx, |s, cx| { s.cluster_host = Some(id); s.cluster_error = None; cx.notify(); })`
    through a `WeakEntity`; and `Button::new("agent-cluster-add").small().label("Add")`
    calling `section.update(cx, |s, cx| s.add_cluster(window, cx))`. Under
    it, when set, `div().id("agent-cluster-error").test_support().text_xs().text_color(colors(cx).danger).child(why)`
    (`crate::theme::colors::colors`), and a muted note: "A cluster is a
    kubeconfig context on a host that has kubectl or helm. The Fleet agent
    reaches it as k8s:NAME only when the scope names it, at that host's
    level; Termon adds the context to every command." The whole body is
    `v_flex().id("agent-clusters").test_support()`.
  - In `agent_page`, between "Fleet levels by tag" and "Fleet plans":

```rust
        .group(
            SettingGroup::new().title("Kubernetes clusters").item(
                SettingItem::render({
                    let section = section.clone();
                    move |_, _, cx| clusters_body(&section, cx)
                })
                .keywords(["kubernetes", "k8s", "kubectl", "helm", "cluster", "context", "fleet"]),
            ),
        )
```

  - `settings/page.rs`, next to `forbidden_input`:

```rust
    /// The cluster context field on the AI agent page.
    #[cfg(test)]
    pub(crate) fn cluster_input(&self, cx: &App) -> Entity<gpui_kit::component::input::InputState> {
        self.agent.read(cx).cluster_name.clone()
    }

    /// Picks the control host for the next cluster, as its menu does.
    #[cfg(test)]
    pub(crate) fn pick_cluster_host(&self, id: String, cx: &mut App) {
        self.agent.update(cx, |section, cx| {
            section.cluster_host = Some(id);
            cx.notify();
        });
    }
```

    (`pick_cluster_host` takes `&self` and `&mut App`; if the borrow of
    `page.read(cx)` conflicts in the test, clone the section entity out
    first: add `fn agent_section(&self) -> Entity<AgentSection>` and update
    it from the test.)
- [ ] **Step 3:** `rtk proxy cargo test -p termon-ui kubernetes_clusters` — PASS.

---

### Task 11: UI: the Fleet grid, the scope box and the plan card

**Files:** `crates/termon-ui/src/fleet/mod.rs`,
`crates/termon-ui/src/agent/panel.rs`, `crates/termon-ui/src/tests.rs`

- [ ] **Step 1: tests (red):**

```rust
#[gpui_kit::test]
async fn the_fleet_grid_shows_a_named_cluster_with_its_badge(cx: &mut TestAppContext) {
    use termon_agent::{AgentEvent, HostRun};
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let host = create_host(
        cx,
        termon_hosts::HostDraft {
            name: "ctl-1".into(),
            hostname: "ctl1.example.com".into(),
            ..Default::default()
        },
    );
    set_agent(cx, handle, |s| {
        s.agent.clusters.insert("prod".into(), host.id.to_string());
    });
    let page = show_fleet(cx, handle, &workspace);
    fleet_do(cx, handle, &page, |page, window, cx| page.set_scope("all", window, cx));
    render(cx, handle);
    assert!(exists(cx, handle, format!("fleet-host-{}", host.id)));
    assert!(!exists(cx, handle, "fleet-k8s-prod".into()), "all names no cluster");

    fleet_do(cx, handle, &page, |page, window, cx| page.set_scope("k8s:prod", window, cx));
    render(cx, handle);
    assert!(exists(cx, handle, "fleet-k8s-prod".into()));
    assert!(exists(cx, handle, "fleet-k8s-badge-prod".into()));
    assert!(!exists(cx, handle, format!("fleet-host-{}", host.id)));

    // Its runs show on its card.
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.apply_for_test(
                AgentEvent::Fleet {
                    host: "k8s:prod".into(),
                    name: "k8s:prod".into(),
                    run: HostRun::Done { ok: true },
                },
                cx,
            )
        })
    });
    assert_eq!(
        cx.update(|cx| page.read(cx).card_status("k8s:prod", cx)).as_deref(),
        Some("ok")
    );

    // An Off control host leaves it out; a bad context says why.
    set_agent(cx, handle, |s| {
        s.agent.set_access(&host.id.to_string(), termon_settings::HostAccess::Off)
    });
    render(cx, handle);
    assert!(!exists(cx, handle, "fleet-k8s-prod".into()));
    fleet_do(cx, handle, &page, |page, window, cx| page.set_scope("k8s:-x", window, cx));
    render(cx, handle);
    assert!(exists(cx, handle, "fleet-scope-error".into()));
}

#[gpui_kit::test]
async fn a_cluster_plan_card_says_termon_adds_the_context(cx: &mut TestAppContext) {
    use termon_agent::Action;
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    let plan: termon_agent::Plan = serde_json::from_value(serde_json::json!({
        "title": "Roll out web", "why": "leak", "target": "k8s:eu",
        "steps": [{"name": "image", "command": "kubectl set image deploy/web web=shop:2",
                   "check": {"command": "kubectl rollout status deploy/web --timeout=120s"},
                   "rollback": "kubectl rollout undo deploy/web"}],
        "verify": {"command": "kubectl get deploy web"}
    }))
    .unwrap();
    let host = termon_rollout::PlanHost {
        id: "k8s:eu".into(),
        name: "k8s:eu".into(),
        level: termon_agent::Level::Ask,
        kube: Some(termon_fleet::Kube {
            context: "eu".into(),
            control: "ctl".into(),
            control_name: "ctl-1".into(),
        }),
    };
    let review = termon_rollout::review(plan, vec![host], &Default::default(), &[]).unwrap();
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.ask_for_test(
                Action::RunPlan {
                    review: Box::new(review),
                    starts_in: None,
                },
                cx,
            )
        })
    });
    render(cx, handle);
    assert!(exists(cx, handle, "agent-plan-k8s-0".into()));
}
```

- [ ] **Step 2: implement.**
  - `fleet/mod.rs`: `Card` gains `kube: Option<termon_fleet::Kube>`.
    `cards()` reads `termon_core::fleet_clusters(settings)` and appends
    `termon_fleet::resolve_clusters(&target, &clusters, &hosts, &levels)`
    as cards with `id: kube.target_id()`, `name: kube.target_id()`, the
    level, and the run found by that id. In `render_grid`, a cluster card's
    element id is `fleet-k8s-{context}`; its title row adds
    `div().id(format!("fleet-k8s-badge-{context}")).test_support().flex_none().px_1().rounded(RADIUS_SM).border_1().border_color(c.border).text_xs().text_color(c.muted).child("k8s")`
    before the level, and a muted `via {control_name}` line under it.
    Hosts keep `fleet-host-{id}`. Scope placeholder: "Scope: all,
    tag:web, host names, or k8s:CONTEXT". Add:

```rust
    /// What a grid card says of its run, by id (`k8s:prod` for a cluster).
    #[cfg(test)]
    pub(crate) fn card_status(&self, id: &str, cx: &App) -> Option<String> {
        let (scope, _) = self.shown_scope(cx);
        let card = self.cards(&scope, cx).ok()?.into_iter().find(|c| c.id == id)?;
        Some(match card.run {
            None => "idle".to_owned(),
            Some(HostRun::Running) => "checking…".to_owned(),
            Some(HostRun::Done { ok: true }) => "ok".to_owned(),
            Some(HostRun::Done { ok: false }) => "errors".to_owned(),
            Some(HostRun::Failed(why)) => why.to_string(),
        })
    }
```

    (Better: move the status text into `fn status_text(run: &Option<HostRun>) -> SharedString`
    used by both `render_grid` and this helper.)
  - `agent/panel.rs` `render_plan_body`, after the batches line:

```rust
        .children(review.kube().then(|| {
            div()
                .id(SharedString::from(format!("agent-plan-k8s-{index}")))
                .test_support()
                .text_xs()
                .text_color(c.muted)
                .child(
                    "Kubernetes: each command runs on its cluster’s control host, with \
                     --context (kubectl) or --kube-context (helm) added by Termon.",
                )
        }))
```

- [ ] **Step 3:** `rtk proxy cargo test -p termon-ui fleet` and
  `rtk proxy cargo test -p termon-ui plan_card` — PASS.

---

### Task 12: docs and full verification

- [ ] **Step 1: `docs/AI_AGENT.md`**, Fleet agent section:
  - Status paragraph: phase 4 (Kubernetes) is built and **checked by
    automated tests only** (pure table tests, the agent's tool tests with a
    fake backend, core tests with the scripted agent and the test SSH
    server, UI tests); no cluster was used and no kubectl or helm ran
    anywhere.
  - Replace "### Not built yet / Phase 4…" with "### Kubernetes": binding
    a context to a control host in Settings (validation, unique names,
    deleted hosts drop their clusters); `k8s:CONTEXT` targets (not in
    `all`, in scope only when named, the control host's level, health
    check cap); the pinned context (one kubectl or helm command, command
    word first, built-in commands only, shell syntax refused, the refused
    flags with `-s` in clusters and `--kube*`, the exact rewrite, the
    final command in the audit and on the card); the k8s read-only list
    and what it refuses (follow, watch, `--raw`, files, secrets, `cluster-info
    dump`, `helm get`); that secret reads are changes (Ask asks,
    Autonomous runs them); the k8s forbidden list; plans (all clusters or
    all hosts, one cluster = one host, k8s checks and rollbacks); tool
    behaviour (`fleet_hosts`, read/list refused, audit ids); that kubectl
    on a plain host isn't read-only and isn't pinned.
  - Read-only and Forbidden sub-sections: a line each pointing to the
    Kubernetes rules.
- [ ] **Step 2: `SECURITY.md`**, the Fleet agent row: replace
  "Kubernetes is not built yet." with: clusters are reached only through
  their control host, at its level; Termon pins the context
  (`kubectl --context 'CTX'`, `helm --kube-context 'CTX'`) and refuses any
  command that names another context, cluster, user, server or kubeconfig
  (`--context`, `--kubeconfig`, `--server`/`-s`, `--token`, `--user`,
  `--cluster`, `--as*`, certificate flags, `--insecure-skip-tls-verify`,
  `--username`/`--password`, any `--kube*`), any shell syntax, an
  environment prefix, a path or a plugin; secrets are never read on
  several clusters at once (get/describe of secrets, `--raw`, files,
  `helm get`), but on one cluster they're a change and an Autonomous
  control host runs them; `kubectl logs` and every k8s output is stored
  in the job's audit (first 4 KiB) like any run output; the built-in k8s
  forbidden list; known gaps (a deny-list can't see what `kubectl delete -f
  FILE` deletes, nor a command hidden behind a shell variable on a plain
  host; kubectl on a plain host isn't pinned; checked by automated tests
  only).
- [ ] **Step 3: `README.md`:** the Fleet agent row says phases 1–4 and adds
  one sentence on `k8s:` targets with the pinned context.
  **`ARCHITECTURE.md`:** `termon-fleet`'s line adds "Kubernetes targets and
  the pinned-context check"; one sentence that clusters are resolved by
  core from Settings and pinned by the agent's tools and plan runner.
- [ ] **Step 4: the spec:** status "phases 1–4 built"; phase 4 checked by
  automated tests only. Add "## As built (phase 4)" after phase 3's,
  linking this plan, with the Decisions above that deviate from the
  design: clusters bound in Settings (context → host), not "a host marked
  as a control host"; `all` excludes clusters and the scope must name
  them; the kubectl read-only list applies only on `k8s:` targets; verb
  first, built-in commands only, `-s` in clusters and `--kube*` refused,
  the splice; `-w`/`-f`/`-k` refused for reads; secret reads are changes;
  forbidden rules apply on any host and cover `oc`, `k3s`, `microk8s`,
  `minikube kubectl`; a plan is all clusters or all hosts; `fleet_run`
  refuses a mix too; audit rows use the control host's id and the name
  `k8s:CTX`.
- [ ] **Step 5:** `rtk proxy cargo fmt --all`;
  `rtk proxy cargo clippy --workspace --all-targets -- -D warnings`;
  `rtk proxy cargo test --workspace`. One build at a time. All clean; note
  the test count.
- [ ] **Step 6: no live check.** There is no cluster, and none is set up.

---

## Self-review notes

- Spec phase 4: control hosts and `k8s:` targets (Tasks 1, 4, 8, 10),
  the kubectl read-only list (Task 2), k8s checks and rollbacks in plans
  (Tasks 5, 7, 9), "a k8s plan step counts as one host" (Task 5), docs
  (Task 12).
- Every k8s command passes `kube_command` before it runs: `fleet_run`
  (Task 6, via `command_for` → `pin`), plan review (Task 5), and `Via`
  pins again at run time (Task 7). The forbidden check runs first
  everywhere, on the command as Claude wrote it.
- The audit keeps the pinned command: `fleet_run` records `commands[i]`;
  `Via` records the pinned command; refusals record Claude's text.
- Names across tasks: `Cluster`, `Kube { context, control, control_name }`,
  `Kube::target_id`, `KUBE_PREFIX`, `MAX_CONTEXT`, `valid_context`,
  `kube_context`, `resolve_clusters`, `Target::Kube`, `Target::names_cluster`,
  `KubeTool`, `kube_command`, `pin`, `kube_read_only`, `kubectl_forbidden`,
  `helm_forbidden`, `pipeline(command, what)`, `AgentSettings.clusters`,
  `PlanHost.kube`, `Reviewed::kube`, `FleetHost.kube`, `FleetHost::{run_on,
  command_for, shown, record_host}`, `target_of`, `Route`, `MIXED_RUN`,
  `KUBE_RULES`, `FleetRules.clusters`, `fleet_clusters`, `card_status`,
  `cluster_input`, `pick_cluster_host`.
- Open risks: deny-list gaps (`kubectl delete -f`, variables on plain
  hosts, `kubectl run`/`create` with any image is a change, not
  forbidden); secret reads on an Autonomous cluster run unasked and land
  in the audit; over-refusals (`-s` in short clusters, a resource named
  `ns`, flags before the verb) cost Claude a retry; helm's and kubectl's
  handling of the context flag before the subcommand is from their docs,
  not a run; the control host as a plain host isn't pinned (same level,
  so no escalation, but its default context applies).
