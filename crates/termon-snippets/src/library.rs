//! Ready-made snippets for everyday server work, in packs the user adds
//! with one click (Snippets → Library). Added snippets are ordinary ones:
//! for every host, tagged with the pack's tag, editable and deletable.
//!
//! None of them run on their own: they're typed at the prompt to be read
//! first (`run_immediately` is off). Names are "Area: what it does", unique
//! across packs.

use crate::SnippetDraft;

/// A set of snippets about one tool.
#[derive(Debug, Clone, Copy)]
pub struct Pack {
    /// Stable id, e.g. `docker`.
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    /// Tag given to each snippet added from the pack.
    pub tag: &'static str,
    pub snippets: &'static [Entry],
}

/// One snippet in a pack.
#[derive(Debug, Clone, Copy)]
pub struct Entry {
    pub name: &'static str,
    pub body: &'static str,
}

impl Pack {
    /// The pack's snippets as form input, for saving.
    pub fn drafts(&self) -> impl Iterator<Item = SnippetDraft> + '_ {
        self.snippets.iter().map(|entry| SnippetDraft {
            name: entry.name.to_owned(),
            body: entry.body.to_owned(),
            tags: self.tag.to_owned(),
            run_immediately: false,
            hosts: Vec::new(),
            groups: Vec::new(),
        })
    }
}

const fn e(name: &'static str, body: &'static str) -> Entry {
    Entry { name, body }
}

/// Every pack, in the order shown.
pub const LIBRARY: &[Pack] = &[
    Pack {
        id: "system",
        name: "System health",
        description: "Disk, memory, CPU, the biggest files and folders, kernel messages.",
        tag: "system",
        snippets: &[
            e("System: disk usage", "df -h -x tmpfs -x devtmpfs"),
            e("System: inode usage", "df -i -x tmpfs -x devtmpfs"),
            e(
                "System: largest folders",
                "sudo du -xh --max-depth=1 {{path:/}} 2>/dev/null | sort -rh | head -n {{count:20}}",
            ),
            e(
                "System: largest files",
                "sudo find {{path:/}} -xdev -type f -size +{{min_size:100M}} -exec ls -lh {} + 2>/dev/null | sort -k5 -rh | head -n {{count:20}}",
            ),
            e("System: memory", "free -h"),
            e(
                "System: top processes by memory",
                "ps aux --sort=-%mem | head -n {{count:15}}",
            ),
            e(
                "System: top processes by CPU",
                "ps aux --sort=-%cpu | head -n {{count:15}}",
            ),
            e("System: load and uptime", "uptime"),
            e("System: who is logged in", "w"),
            e(
                "System: recent kernel messages",
                "sudo dmesg -T | tail -n {{lines:50}}",
            ),
        ],
    },
    Pack {
        id: "systemd",
        name: "Services (systemd)",
        description: "Status, restarts, logs and failed units.",
        tag: "systemd",
        snippets: &[
            e("Service: status", "systemctl status {{service}} --no-pager"),
            e(
                "Service: restart and check",
                "sudo systemctl restart {{service}} && systemctl status {{service}} --no-pager",
            ),
            e(
                "Service: follow logs",
                "journalctl -u {{service}} -f -n {{lines:100}}",
            ),
            e(
                "Service: logs in a time window",
                "journalctl -u {{service}} --since \"{{since:1 hour ago}}\" --no-pager",
            ),
            e(
                "Service: errors since boot",
                "journalctl -b -p err --no-pager",
            ),
            e("Service: failed units", "systemctl --failed"),
            e(
                "Service: enable at boot and start",
                "sudo systemctl enable --now {{service}}",
            ),
            e("Service: reload unit files", "sudo systemctl daemon-reload"),
        ],
    },
    Pack {
        id: "docker",
        name: "Docker",
        description: "Containers, logs, shells, resource use and clean-up.",
        tag: "docker",
        snippets: &[
            e(
                "Docker: running containers",
                "docker ps --format 'table {{.Names}}\\t{{.Image}}\\t{{.Status}}\\t{{.Ports}}'",
            ),
            e("Docker: all containers with size", "docker ps -a --size"),
            e(
                "Docker: follow a container's logs",
                "docker logs -f --tail {{lines:100}} {{container}}",
            ),
            e(
                "Docker: shell into a container",
                "docker exec -it {{container}} {{shell:sh}}",
            ),
            e(
                "Docker: restart a container",
                "docker restart {{container}}",
            ),
            e("Docker: resource use", "docker stats --no-stream"),
            e(
                "Docker: container IP addresses",
                "docker inspect -f '\\{{range .NetworkSettings.Networks}}{{.IPAddress}} \\{{end}}' {{container}}",
            ),
            e("Docker: disk use", "docker system df"),
            e(
                "Docker: remove stopped containers and dangling images",
                "docker container prune -f && docker image prune -f",
            ),
        ],
    },
    Pack {
        id: "compose",
        name: "Docker Compose",
        description: "Status, logs, updates and shells for a Compose project.",
        tag: "compose",
        snippets: &[
            e("Compose: status", "docker compose ps"),
            e(
                "Compose: follow a service's logs",
                "docker compose logs -f --tail {{lines:100}} {{service}}",
            ),
            e(
                "Compose: pull and recreate",
                "docker compose pull && docker compose up -d",
            ),
            e(
                "Compose: rebuild a service",
                "docker compose up -d --build {{service}}",
            ),
            e(
                "Compose: restart a service",
                "docker compose restart {{service}}",
            ),
            e(
                "Compose: shell into a service",
                "docker compose exec {{service}} {{shell:sh}}",
            ),
            e("Compose: show the resolved config", "docker compose config"),
            e("Compose: stop the project", "docker compose down"),
        ],
    },
    Pack {
        id: "kubernetes",
        name: "Kubernetes",
        description: "Pods, logs, events, rollouts and port-forwards with kubectl.",
        tag: "kubernetes",
        snippets: &[
            e(
                "Kubernetes: current context and namespace",
                "kubectl config current-context && kubectl config view --minify -o jsonpath='{..namespace}'",
            ),
            e(
                "Kubernetes: pods in a namespace",
                "kubectl get pods -n {{namespace:default}} -o wide",
            ),
            e(
                "Kubernetes: pods that aren't running",
                "kubectl get pods -A --field-selector=status.phase!=Running",
            ),
            e(
                "Kubernetes: follow a pod's logs",
                "kubectl logs -f --tail={{lines:100}} -n {{namespace:default}} {{pod}}",
            ),
            e(
                "Kubernetes: logs before the last crash",
                "kubectl logs --previous -n {{namespace:default}} {{pod}}",
            ),
            e(
                "Kubernetes: describe a pod",
                "kubectl describe pod -n {{namespace:default}} {{pod}}",
            ),
            e(
                "Kubernetes: recent events",
                "kubectl get events -n {{namespace:default}} --sort-by=.lastTimestamp",
            ),
            e(
                "Kubernetes: shell into a pod",
                "kubectl exec -it -n {{namespace:default}} {{pod}} -- {{shell:sh}}",
            ),
            e(
                "Kubernetes: restart a deployment",
                "kubectl rollout restart deployment/{{deployment}} -n {{namespace:default}}",
            ),
            e(
                "Kubernetes: rollout status",
                "kubectl rollout status deployment/{{deployment}} -n {{namespace:default}}",
            ),
            e(
                "Kubernetes: port-forward",
                "kubectl port-forward -n {{namespace:default}} {{target:svc/web}} {{local_port:8080}}:{{remote_port:80}}",
            ),
            e(
                "Kubernetes: resource use",
                "kubectl top nodes && kubectl top pods -A --sort-by=memory",
            ),
            e(
                "Kubernetes: pod names only",
                "kubectl get pods -n {{namespace:default}} -o go-template='\\{{range .items}}{{.metadata.name}}\\{{\"\\n\"}}\\{{end}}'",
            ),
        ],
    },
    Pack {
        id: "nginx",
        name: "Web server (nginx)",
        description: "Config checks, reloads, sites, a reverse proxy, logs, top clients and certificates.",
        tag: "nginx",
        snippets: &[
            e("nginx: test the config", "sudo nginx -t"),
            e(
                "nginx: test and reload",
                "sudo nginx -t && sudo systemctl reload nginx",
            ),
            e(
                "nginx: follow the access log",
                "sudo tail -f {{log:/var/log/nginx/access.log}}",
            ),
            e(
                "nginx: follow the error log",
                "sudo tail -f {{log:/var/log/nginx/error.log}}",
            ),
            e(
                "nginx: top client IPs",
                "sudo awk '{print $1}' {{log:/var/log/nginx/access.log}} | sort | uniq -c | sort -rn | head -n {{count:20}}",
            ),
            e(
                "nginx: responses by status code",
                "sudo awk '{print $9}' {{log:/var/log/nginx/access.log}} | sort | uniq -c | sort -rn",
            ),
            e(
                "nginx: certificate dates",
                "echo | openssl s_client -servername {{domain}} -connect {{domain}}:443 2>/dev/null | openssl x509 -noout -dates",
            ),
            e("nginx: show the full config", "sudo nginx -T | less"),
            e(
                "nginx: list sites",
                "ls -l /etc/nginx/sites-available/ /etc/nginx/sites-enabled/",
            ),
            e(
                "nginx: reverse proxy site",
                "sudo tee /etc/nginx/sites-available/{{domain}} > /dev/null <<'EOF'
server {
    listen 80;
    server_name {{domain}};

    location / {
        proxy_pass http://127.0.0.1:{{port:3000}};
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection \"upgrade\";
    }
}
EOF",
            ),
            e(
                "nginx: enable a site",
                "sudo ln -s /etc/nginx/sites-available/{{site}} /etc/nginx/sites-enabled/ && sudo nginx -t && sudo systemctl reload nginx",
            ),
            e(
                "nginx: disable a site",
                "sudo rm /etc/nginx/sites-enabled/{{site}} && sudo nginx -t && sudo systemctl reload nginx",
            ),
            e(
                "nginx: HTTPS certificate (certbot)",
                "sudo certbot --nginx -d {{domain}}",
            ),
            e(
                "nginx: test certificate renewal",
                "sudo certbot renew --dry-run",
            ),
        ],
    },
    Pack {
        id: "install",
        name: "Install",
        description: "Common setup on a fresh server: packages, Docker, Node.js, nginx, \
                      certbot, firewall, swap and automatic security updates.",
        tag: "install",
        snippets: &[
            e(
                "Install: update packages (apt)",
                "sudo apt update && sudo apt upgrade",
            ),
            e(
                "Install: everyday tools (apt)",
                "sudo apt update && sudo apt install -y curl wget git unzip jq htop ca-certificates build-essential",
            ),
            e(
                "Install: everyday tools (dnf)",
                "sudo dnf install -y curl wget git unzip jq htop ca-certificates gcc make",
            ),
            e(
                "Install: Docker (official script)",
                "curl -fsSL https://get.docker.com -o get-docker.sh && sudo sh get-docker.sh && rm get-docker.sh",
            ),
            e(
                "Install: use Docker without sudo",
                "sudo usermod -aG docker $USER && echo 'Log out and back in for this to apply.'",
            ),
            e(
                "Install: Node.js LTS (NodeSource, apt)",
                "curl -fsSL https://deb.nodesource.com/setup_lts.x | sudo -E bash - && sudo apt install -y nodejs && node --version",
            ),
            e(
                "Install: nginx (apt)",
                "sudo apt update && sudo apt install -y nginx && sudo systemctl enable --now nginx",
            ),
            e(
                "Install: certbot for nginx (apt)",
                "sudo apt install -y certbot python3-certbot-nginx",
            ),
            e(
                "Install: firewall with SSH allowed (ufw)",
                "sudo apt install -y ufw && sudo ufw allow OpenSSH && sudo ufw enable && sudo ufw status",
            ),
            e(
                "Install: swap file",
                "sudo fallocate -l {{size:2G}} /swapfile && sudo chmod 600 /swapfile && sudo mkswap /swapfile && sudo swapon /swapfile && echo '/swapfile none swap sw 0 0' | sudo tee -a /etc/fstab",
            ),
            e(
                "Install: automatic security updates (apt)",
                "sudo apt install -y unattended-upgrades && sudo dpkg-reconfigure -plow unattended-upgrades",
            ),
            e(
                "Install: set the time zone",
                "sudo timedatectl set-timezone {{zone:UTC}} && timedatectl",
            ),
        ],
    },
    Pack {
        id: "go",
        name: "Go",
        description: "Install the latest Go, then build, test, cross-compile and tidy modules.",
        tag: "go",
        snippets: &[
            e(
                "Go: install the latest version",
                "V=$(curl -fsSL 'https://go.dev/VERSION?m=text' | head -n1) && A=$(uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/') && curl -fsSLO \"https://go.dev/dl/$V.linux-$A.tar.gz\" && sudo rm -rf /usr/local/go && sudo tar -C /usr/local -xzf \"$V.linux-$A.tar.gz\" && rm \"$V.linux-$A.tar.gz\" && /usr/local/go/bin/go version",
            ),
            e(
                "Go: add to PATH",
                "echo 'export PATH=$PATH:/usr/local/go/bin:$HOME/go/bin' >> ~/.profile && . ~/.profile && go version",
            ),
            e(
                "Go: version and environment",
                "go version && go env GOPATH GOROOT GOOS GOARCH",
            ),
            e("Go: build", "go build -o {{output:app}} {{package:.}}"),
            e(
                "Go: build for Linux",
                "CGO_ENABLED=0 GOOS=linux GOARCH={{arch:amd64}} go build -o {{output:app}} {{package:.}}",
            ),
            e("Go: test with the race detector", "go test -race ./..."),
            e("Go: vet", "go vet ./..."),
            e(
                "Go: tidy and verify modules",
                "go mod tidy && go mod verify",
            ),
            e("Go: update dependencies", "go get -u ./... && go mod tidy"),
            e("Go: install a tool", "go install {{module}}@latest"),
        ],
    },
    Pack {
        id: "rust",
        name: "Rust",
        description: "Install Rust with rustup, then build, test, lint and install tools.",
        tag: "rust",
        snippets: &[
            e(
                "Rust: build dependencies (apt)",
                "sudo apt update && sudo apt install -y build-essential pkg-config libssl-dev",
            ),
            e(
                "Rust: install with rustup",
                "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y && . \"$HOME/.cargo/env\" && rustc --version",
            ),
            e(
                "Rust: update the toolchain",
                "rustup update && rustc --version",
            ),
            e("Rust: release build", "cargo build --release"),
            e(
                "Rust: format, lint and test",
                "cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test",
            ),
            e("Rust: install a tool", "cargo install --locked {{crate}}"),
            e(
                "Rust: add a build target",
                "rustup target add {{target:x86_64-unknown-linux-musl}}",
            ),
            e(
                "Rust: space used by builds",
                "du -sh target ~/.cargo/registry 2>/dev/null",
            ),
        ],
    },
    Pack {
        id: "network",
        name: "Network",
        description: "Open ports, HTTP checks, DNS and firewall status.",
        tag: "network",
        snippets: &[
            e("Network: listening ports", "sudo ss -tulpn"),
            e(
                "Network: what listens on a port",
                "sudo ss -tlpn 'sport = :{{port}}'",
            ),
            e(
                "Network: HTTP status and time",
                "curl -sS -o /dev/null -w '%{http_code} %{time_total}s\\n' {{url:http://localhost}}",
            ),
            e("Network: response headers", "curl -sSI {{url}}"),
            e("Network: DNS lookup", "dig +short {{name}}"),
            e("Network: trace the route", "tracepath {{host}}"),
            e("Network: firewall status (ufw)", "sudo ufw status verbose"),
            e(
                "Network: connections by remote address",
                "ss -tn state established | awk 'NR>1 {print $4}' | sort | uniq -c | sort -rn | head -n {{count:20}}",
            ),
        ],
    },
    Pack {
        id: "git",
        name: "Git deploys",
        description: "Pull, check what changed, deploy a tag, find who changed a line.",
        tag: "git",
        snippets: &[
            e("Git: status and branch", "git status -sb"),
            e("Git: pull (fast-forward only)", "git pull --ff-only"),
            e(
                "Git: what the last pull brought",
                "git log --oneline HEAD@{1}..HEAD",
            ),
            e(
                "Git: recent history",
                "git log --oneline --graph -n {{count:20}}",
            ),
            e(
                "Git: deploy a tag",
                "git fetch --tags && git checkout {{tag}}",
            ),
            e(
                "Git: stash, pull, reapply",
                "git stash && git pull --ff-only && git stash pop",
            ),
            e(
                "Git: who changed these lines",
                "git blame -L {{from}},{{to}} {{file}}",
            ),
        ],
    },
    Pack {
        id: "databases",
        name: "Databases",
        description: "PostgreSQL, MySQL and Redis: activity, sizes and backups.",
        tag: "database",
        snippets: &[
            e(
                "PostgreSQL: connections per database",
                "sudo -u postgres psql -c 'select datname, count(*) from pg_stat_activity group by 1 order by 2 desc;'",
            ),
            e(
                "PostgreSQL: database sizes",
                "sudo -u postgres psql -c 'select datname, pg_size_pretty(pg_database_size(datname)) from pg_database order by pg_database_size(datname) desc;'",
            ),
            e(
                "PostgreSQL: back up a database",
                "sudo -u postgres pg_dump -Fc {{database}} > {{database}}-$(date +%F).dump",
            ),
            e(
                "MySQL: running queries",
                "sudo mysql -e 'SHOW FULL PROCESSLIST;'",
            ),
            e(
                "MySQL: back up a database",
                "sudo mysqldump --single-transaction {{database}} | gzip > {{database}}-$(date +%F).sql.gz",
            ),
            e("Redis: server info", "redis-cli info {{section:server}}"),
            e(
                "Redis: memory use",
                "redis-cli info memory | grep used_memory_human",
            ),
        ],
    },
];

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::{fill, placeholders};

    #[test]
    fn every_snippet_passes_the_form_and_names_are_unique() {
        let mut names = HashSet::new();
        let mut ids = HashSet::new();
        for pack in LIBRARY {
            assert!(ids.insert(pack.id), "pack {}", pack.id);
            assert!(!pack.snippets.is_empty());
            for draft in pack.drafts() {
                assert!(
                    names.insert(draft.name.to_lowercase()),
                    "{} is in two packs",
                    draft.name
                );
                let saved = draft
                    .validate()
                    .unwrap_or_else(|e| panic!("{}: {e:?}", draft.name));
                // A tab would trigger the shell's completion as it's typed.
                assert!(!saved.body.contains('\t'), "{}", draft.name);
                assert!(!saved.run_immediately, "typed, not run");
                assert_eq!(saved.tags, [pack.tag]);
                // Filled with sample values, no `{{` is left except Go
                // templates.
                let filled = fill(&saved.body, |_| Some("x".into())).unwrap();
                assert!(
                    !filled.contains("{{") || filled.contains("{{."),
                    "{}: {filled}",
                    draft.name
                );
            }
        }
    }

    #[test]
    fn the_reverse_proxy_site_asks_for_its_domain_and_port_once() {
        let nginx = LIBRARY.iter().find(|p| p.id == "nginx").unwrap();
        let site = nginx
            .snippets
            .iter()
            .find(|s| s.name == "nginx: reverse proxy site")
            .unwrap();
        let asks: Vec<_> = placeholders(site.body)
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(asks, ["domain", "port"]);
        let filled = fill(site.body, |name| {
            Some(
                if name == "port" {
                    "8080"
                } else {
                    "example.com"
                }
                .into(),
            )
        })
        .unwrap();
        assert!(filled.starts_with("sudo tee /etc/nginx/sites-available/example.com "));
        assert!(filled.contains("server_name example.com;"));
        assert!(filled.contains("proxy_pass http://127.0.0.1:8080;"));
        assert!(filled.ends_with("\nEOF"));
    }

    #[test]
    fn installs_find_versions_themselves() {
        // Nothing to keep up to date: the latest Go and Rust are looked up.
        for name in [
            "Go: install the latest version",
            "Rust: install with rustup",
        ] {
            let entry = LIBRARY
                .iter()
                .flat_map(|p| p.snippets)
                .find(|s| s.name == name)
                .unwrap();
            assert!(placeholders(entry.body).is_empty(), "{name}");
        }
    }

    #[test]
    fn templates_and_placeholders_are_told_apart() {
        let docker = LIBRARY.iter().find(|p| p.id == "docker").unwrap();
        let ip = docker
            .snippets
            .iter()
            .find(|s| s.name == "Docker: container IP addresses")
            .unwrap();
        let asks: Vec<_> = placeholders(ip.body).into_iter().map(|p| p.name).collect();
        assert_eq!(asks, ["container"]);
        assert_eq!(
            fill(ip.body, |_| Some("web".into())).unwrap(),
            "docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' web"
        );
    }
}
