# Run the image

The image holds one binary, `bento`, on distroless Debian 13: no shell, no package manager, and the non-root user 65532. A release publishes it to the GitHub Container Registry, signed, with an SBOM and build provenance ([ADR 0030](../adr/0030-pin-scan-and-sign-the-image.md)). This guide checks an image before it runs, then runs it with as few rights as it needs. Which commands to run, and in which order, is in [build and deployment](../product/build-and-deployment.md#deployment-procedure).

## 1. Check the image

Find the digest that the tag of the version you want points at, check that digest's signature, then run that digest, never the tag: a tag can be moved to another image.

```sh
IMAGE=ghcr.io/<owner>/<repo>
DIGEST=$(docker buildx imagetools inspect "$IMAGE:<version>" | awk '$1 == "Digest:" { print $2 }')
cosign verify "$IMAGE@$DIGEST" \
  --certificate-identity-regexp '^https://github\.com/<owner>/<repo>/\.github/workflows/release\.yml@refs/tags/v[^/]+$' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com > /dev/null \
  && echo "$IMAGE@$DIGEST"
```

There is no public key to get first. Each release makes a key of its own, in memory, and [Sigstore](https://docs.sigstore.dev/about/security/) certifies that it is the release workflow's. The private half is never stored. The signature, which is in the registry beside the image, holds the certificate, and cosign checks that against Sigstore's own keys, which it gets by itself.

The identity says that this repository's release workflow built the image, from a version tag. cosign matches the pattern anywhere in the identity, so it ends with `$`: without it, a tag such as `v1/x` would pass too, which a ruleset for `v*` alone does not protect. A project that signs with a key, as a private one does, checks with `cosign verify --key cosign.pub -a ref=refs/tags/v<version> "$IMAGE@$DIGEST"` instead, where the `ref` says which version signed this digest. Only a job in the `release` environment can read the key, and only a run on a `v*` tag, which only those whom the tags' ruleset lets through may push, can use that environment, so a key signature means a version tag's run made it. That holds only while the key lives in that environment alone: a copy kept as a repository or organization secret can be read by a run on any branch, which could sign anything with it ([ADR 0057](../adr/0057-keep-the-signing-key-to-version-tags.md)).

Use cosign 3.0.4 or later. cosign 2 looks elsewhere for a signature, and answers `no signatures found` for an image that the release signed. cosign 3.0.0 to 3.0.2 ignore `-a ref=`: they accept a key's signature of any other version, and record no `ref` in those they make. 3.0.4 also fixes a flaw in how cosign checks a signature's log entry ([GHSA-whqx-f9j3-ch6m](https://github.com/sigstore/cosign/security/advisories/GHSA-whqx-f9j3-ch6m)).

What is in the image, and how it was built, both covered by that signature:

```sh
docker buildx imagetools inspect "$IMAGE@sha256:<digest>" --format '{{ json .SBOM }}'
docker buildx imagetools inspect "$IMAGE@sha256:<digest>" --format '{{ json .Provenance }}'
```

The SBOM, in SPDX, lists Debian's packages and the crates compiled into the binary, which `cargo auditable` records inside it. The provenance names the commit, the workflow and the build's inputs. That commit is the release's source, whatever its tag says now: a tag that was moved shows as another one, with `git rev-parse 'v<version>^{commit}'` in a new clone, since git does not move a tag that a clone already has. A scanner reads the crates too: `grype "$IMAGE@sha256:<digest>"`, or `trivy image`.

### Replace the signing key

A project that signs with a key replaces it when a copy may exist: a key that was ever committed, or ever a repository or organization secret, which a run on any branch could read, counts ([ADR 0057](../adr/0057-keep-the-signing-key-to-version-tags.md)). Do it in this order, so that no image is signed with the old key once deployers trust the new one, each image you may roll back to whose digest a trusted record names still passes the check, and new instances of the image that serves can still start: deployers trust both keys from step 2, before anything is re-signed, until an image that the new key signed serves, and no longer.

1. In the project's checkout, run `export GH_REPO=$(gh repo view --json nameWithOwner --jq .nameWithOwner)`, then `echo "$GH_REPO"`, and check that it prints this repository's name: `gh repo view` names one of the checkout's remotes, which may be another repository's, such as Bento's. Each `gh` command below acts on the repository that `GH_REPO` names, wherever it runs, even over the remote of a checkout it runs in, so a value left from earlier work would have them act on another repository. Name the image as the release does, in lower case: `IMAGE=ghcr.io/$(printf '%s' "$GH_REPO" | tr '[:upper:]' '[:lower:]')`. Both last only as long as this shell: in another one, set them again and check them, in the checkout, before you go on. Disable the release workflow until step 4, `gh workflow disable release.yml`, so that neither a tag's push nor Run workflow starts it. Let each run that is going end, or cancel it, and wait until each has completed, since a cancelled job may still be finishing a step: run `gh api --paginate "repos/$GH_REPO/actions/workflows/release.yml/runs?per_page=100" --jq '.workflow_runs[] | select(.status != "completed") | .id'` until it prints nothing and exits 0, which `echo $?` shows. It reads every run of the workflow, a page of 100 at a time, and prints the id of each that has not completed; it prints nothing either when it cannot read them, such as without a `gh` login, but then exits non-zero.
2. Make the new pair with `cosign generate-key-pair --output-key-prefix new-cosign`, in an empty directory outside the checkout, and run the commands below in that directory. It writes `new-cosign.key` and `new-cosign.pub`, so that no command takes the old key for the new one. Publish `new-cosign.pub` beside the old `cosign.pub`, and give both to deployers and admission policies, so that a signature by either key is enough. An admission policy may ask for every key that it names, or a cluster for every policy that matches the image: it would then refuse an image that only one of the keys signed. So check, in a dry run, that the image that serves, which the new key has not signed yet, is still accepted, before you go on.
3. Re-sign with the new key the digest that serves now, from which new instances start, and each one you may roll back to. Before re-signing one, verify that its exact digest matches a trusted record of the version tag run, such as the build summary of the successful `release.yml` run that published that version or a deployment record that independently captured the digest from that run. Neither the old signature nor the current registry tag provides that evidence: someone with the old key and registry write access could sign another image and move the tag to it. Skip any digest you cannot independently verify: once deployers trust the new key alone, it fails the check. Never roll back to it, and if no earlier image qualifies, fix forward with a new release. If the one that serves now is skipped, step 4 releases and deploys a new one before the old key goes. For a verified digest, set `DIGEST` to it, and sign it with its original tag ref, an account with registry write access, and cosign 3.0.4 or later, since an earlier 3 may leave the ref out: `cosign sign --key new-cosign.key -a ref=refs/tags/<its tag> "$IMAGE@$DIGEST"`. A signature that cosign 2 makes passes its own check, but cosign 3, which deployers need for the release's images, does not look for it on them, so they would refuse the image once the old key goes. Check each one you signed, as step 5 does, before you go on: step 4 deletes `new-cosign.key`, and nothing can be re-signed after that. From now until step 5 removes the old key, freeze deployments: promote or roll back to no digest but those that this step re-signs and, in step 4, a new release, since no other could start once the old key goes.
4. Check once more that `echo "$GH_REPO"` prints this repository's name, since the next command sends the new private key there. Set both `COSIGN_PRIVATE_KEY` and `COSIGN_PASSWORD` in the `release` environment if your plan supports it: run `gh secret set COSIGN_PRIVATE_KEY --env release < new-cosign.key` and `gh secret set COSIGN_PASSWORD --env release`, then remove any repository copies of both secrets and remove this repository's access to any organization copies. If the repository is private and still on GitHub Free, replace both repository secrets instead, with the same two commands without `--env release`, and keep the Free plan configuration of the [new project guide](new-project.md#7-protect-the-repository). Delete `new-cosign.key`, and every stored copy of the old key that you control. Then, not before, enable the release workflow, `gh workflow enable release.yml`: a release now signs with the new key, which deployers trust. If step 3 skipped the digest that serves, release now, check the new release's digest with the new key as step 5 does, and deploy it, so that new instances start from an image that the new key signed. Go on to step 5 as soon as an image that the new key signed serves: until then, deployers accept what a copy of the old key signs, as they did before the replacement started.
5. Just before you remove the old key, check with the new one each digest that a deployment runs, or may start or roll back to, with `DIGEST` set to each in turn: `cosign verify --key new-cosign.pub -a ref=refs/tags/<its tag> "$IMAGE@$DIGEST"`, as in [section 1](#1-check-the-image). Replace one that fails with a new release, or make sure that nothing starts it or rolls back to it. Then check, in a dry run of the deployers' own policy without the old key, that they accept the image that serves: while they hold both keys, the old one hides a mistake in how they got the new one. Only once all of this passes, remove the old `cosign.pub` everywhere, since a copy of the old key could still sign, and never put it back: publish the new one as `cosign.pub` in its place. Check each later release's digest with the new key before you deploy it. When you are done, run `unset GH_REPO`: left set, it would have `gh` change this repository from another project's checkout.

## 2. Run it with Docker

```sh
docker run --read-only --cap-drop ALL --security-opt no-new-privileges:true \
  --memory 768m --pids-limit 256 \
  -v bento-files:/data/files --env-file prod.env -p 8080:8080 \
  "$IMAGE@sha256:<digest>"
```

What it serves is what the project turned on in its `app.toml`, which the image carries at `/app.toml`: Bento's own image serves REST alone, without uploads ([Switches](../architecture.md#switches)). For one environment, set a switch in `prod.env`, such as `APP_GRAPHQL=true` or `FILES_ENABLED=true`, which wins over the file, or mount another file and name it with `APP_CONFIG_FILE`. Every container of a deployment needs the same ones, `work` and the one-off commands too: the command below for one-off commands, with `routes` in place of `migrate`, lists what they serve.

The volume is for the files module, and goes where the files are kept, `FILES_LOCAL_DIR`, which is `/data/files` in the image. A new volume that is mounted there belongs to user 65532, as that directory does. Anywhere else, Docker gives a new volume to root, and `serve` and `work` stop as they start, so leave `FILES_LOCAL_DIR` out of `prod.env`. What the server stores, only root and user 65532 can read, so a backup runs as user 65532, in a container that mounts the volume. With `FILES_STORAGE=s3`, or where that module never ran, leave the volume out.

To keep the files in a directory of the machine, mount that at `/data/files` instead. It must belong to user 65532, and have mode 700: everyone who can enter it can read what 0.3.0 and the releases before stored there ([KI-49](../product/known-issues.md#known-issues)).

Keep 0.3.0, and any release before it, behind a proxy that takes each request's body whole before it passes it on, and reads each answer as it comes, as nginx does by default. Without one, a few connections from anyone can use up the container's memory ([KI-58](../product/known-issues.md#known-issues)), or keep everyone else out ([KI-59](../product/known-issues.md#known-issues)), and a few hundred ([KI-61](../product/known-issues.md#known-issues)), or a few thousand short ones ([KI-60](../product/known-issues.md#known-issues)), can use that memory up too. So can one GraphQL query from a user, whatever the proxy ([KI-62](../product/known-issues.md#known-issues)): have it refuse `/graphql` where no client uses that, and otherwise a body of more than 1 KiB there. With any release, have that proxy limit the connections of each address too, such as with nginx's `limit_conn`: `APP_MAX_CONNECTIONS` is one count for everyone, so one address that sends a request now and then on each of 1,024 connections leaves none for the others.

`prod.env` holds secrets, such as the database's password and the root key, `APP_ENCRYPTION_KEY`, without which no command but `migrate`, `migrations` and `routes` starts ([encrypt sensitive data](encrypt-sensitive-data.md)). Keep it outside the checkout, where neither git nor a build of the image leaves out a file of that name, and let nobody else read it. Docker takes `--env-file` more than once, so the secrets can have a file of their own, apart from the other settings.

The database's login in it can write what the server writes. Give people, reports and backups one that only reads, and, where you want it strict, list in `ACCESS_ADMINS` who may be an admin ([decide who is an admin](decide-who-is-an-admin.md)).

| Setting | Why |
|---|---|
| `--read-only` | Nothing in the container's root filesystem can change, so code that an attacker runs cannot alter the image's files or leave files beside them. A mounted volume stays writable, and keeps what is written to it: with `FILES_STORAGE=local`, such code can leave files in `FILES_LOCAL_DIR`, where the binary writes uploads. Files in S3 (`FILES_STORAGE=s3`) need no writable path at all. |
| `--cap-drop ALL` | The binary needs no Linux capability: it listens on 8080, not below 1024, and changes no file's owner. |
| `--security-opt no-new-privileges:true` | Nothing in the container can gain rights through a setuid binary or file capabilities. The image has neither, and this keeps it so. |
| User 65532 | The image's `nonroot` user, which the `Dockerfile` sets by number, so that the image stays non-root whatever its base. `--user 65532:65532` says it again. Never run the image as root. |
| `--memory`, `--pids-limit` | Bound what one container can take. 768 MiB leaves room for the files that one process carries at once by default ([section 3](#3-run-it-in-kubernetes)). 256 is a starting point, Not measured. Set both from your own load. |
| seccomp, AppArmor, SELinux | Keep the runtime's defaults: Docker's default seccomp profile, the `docker-default` AppArmor profile, and the `container_t` SELinux type. The binary needs nothing they deny. Never run it `unconfined`. |

**A database on another machine,** another container included, must prove over TLS who it is, or every command stops as it starts ([ADR 0135](../adr/0135-have-a-remote-postgres-prove-who-it-is.md)). Where a public authority signed its certificate, the URL needs nothing more. Where your own did, or the provider's, as for Amazon RDS, mount the file of its certificates, which user 65532 must be able to read, with `-v ./postgres-ca.pem:/etc/bento/postgres-ca.pem:ro`, and end the URL with `?sslmode=verify-full&sslrootcert=/etc/bento/postgres-ca.pem`. The certificate holds the server's name as a `subjectAltName`, and is not an authority's: one that signed itself, as `openssl req -x509` makes it, passes only when it is made with `-addext basicConstraints=critical,CA:FALSE` and `-addext subjectAltName=DNS:<name>`.

On a network that you trust with the password and the data, and on no other, end the URL with `?sslmode=require` where the server has TLS but no such certificate, or with `?sslmode=disable` where it has no TLS, as a Postgres container has none by default. Neither proves who the server is.

**To keep what goes to that database unreadable to a future quantum computer too,** give it a post-quantum key exchange, which Bento asks for first ([ADR 0213](../adr/0213-ask-postgres-for-a-post-quantum-key-exchange.md)): Postgres 18 or later, with OpenSSL 3.5 or later, and this in `postgresql.conf`, since it is not the default:

```ini
ssl_groups = 'X25519MLKEM768:X25519:prime256v1'
```

Without it, everything works, with an older key exchange: whoever records such a connection can read it once a quantum computer can undo that. With OpenSSL 3.5 or later on your side, this prints `Negotiated TLS1.3 group: X25519MLKEM768` where the database has it, and `<NULL>` where it has not:

```sh
openssl s_client -starttls postgres -connect db.example.com:5432 -groups X25519MLKEM768 </dev/null | grep 'Negotiated TLS1.3 group'
```

With a [pooler](#5-put-a-connection-pooler-in-front-of-postgres) in front, Bento connects to that, so run it against the pooler's address too.

Without a volume, `/data/files` is part of the read-only root, so `serve` and `work` stop when they start, where the files module is on: each writes a file there first, and names `FILES_LOCAL_DIR` when it cannot ([KI-21](../product/known-issues.md)).

One-off commands run with the same settings, and need no volume but the file of Postgres's certificates, where a database URL names one: `docker run --rm --read-only --cap-drop ALL --security-opt no-new-privileges:true --env-file prod.env "$IMAGE@sha256:<digest>" migrate`. Where `migrate` connects as a role of its own ([two database roles](../product/build-and-deployment.md#two-database-roles)), give it, and `migrations`, which reads what it wrote, an env file of its own instead, with that role's database URLs, which are all the two need; the other one-off commands keep the instances' settings, `DATABASE_RUN_MIGRATIONS=false` among them.

**To remove it,** delete the container, then its image, and the volume that holds the uploaded files: `docker rm --force <container>`, `docker image rm "$IMAGE@sha256:<digest>"` and `docker volume rm bento-files`. What it kept elsewhere stays there: in Postgres, in a schema for each module, and in the S3 bucket, the queue and the cache server that its settings name.

Checked on 2026-12-05 with Docker's defaults:

- **The server:** it ran with the settings above and a volume, answered 200 on `/health/live` and `/health/ready`, and left nothing in the volume.
- **`serve` and `work`, without a volume:** each stopped at once, with `FILES_LOCAL_DIR /data/files cannot be written` and "Read-only file system (os error 30)".
- **One-off commands, without a volume:** `migrate` applied the migrations, and `grant-role` got through startup to its own error.
- **With the files module off,** on 2026-12-29, on an image of #439's branch, with the settings above but without a volume: `migrate` made no `files` schema, and `serve` answered 200 on `/health/ready`, and 404 on `/api/v1/files` and `/graphql`. With `FILES_ENABLED=true`, it stopped as above. A file that was mounted and named with `APP_CONFIG_FILE` turned GraphQL on.
- **Removing it,** on 2026-12-25, with a small image in place of Bento's: the container, the image and the volume were gone.
- **Not checked:** AppArmor and SELinux hosts.

## 3. Run it in Kubernetes

The same settings, as a pod's security context. They meet the `restricted` [Pod Security Standard](https://kubernetes.io/docs/concepts/security/pod-security-standards/), so the namespace can enforce it.

```yaml
apiVersion: apps/v1
kind: Deployment
metadata:
  name: bento
spec:
  replicas: 2
  selector:
    matchLabels: { app: bento }
  template:
    metadata:
      labels: { app: bento }
    spec:
      # The API never calls Kubernetes.
      automountServiceAccountToken: false
      # Stopping takes APP_SHUTDOWN_DELAY_SECS (5 in the image), then up to
      # APP_REQUEST_TIMEOUT_SECS (30) and 10 seconds for the requests in
      # flight. The workers, which this pod runs too, stop meanwhile, a job
      # in hand within its kind's timeout (60 seconds by default). Then up to
      # 6 seconds go to the jobs still being queued, and up to 17 to the last
      # telemetry: 5 for each OpenTelemetry signal, then 2 for Sentry. With
      # APP_RUN_WORKERS=false, 70 is enough.
      terminationGracePeriodSeconds: 85
      securityContext:
        runAsNonRoot: true
        runAsUser: 65532
        runAsGroup: 65532
        seccompProfile: { type: RuntimeDefault }
      containers:
        - name: bento
          image: ghcr.io/<owner>/<repo>@sha256:<digest>
          ports:
            - containerPort: 8080
          envFrom:
            - secretRef: { name: bento }
          env:
            # A Job runs `migrate` before each rollout.
            - name: DATABASE_RUN_MIGRATIONS
              value: "false"
          securityContext:
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
            capabilities: { drop: ["ALL"] }
          readinessProbe:
            httpGet: { path: /health/ready, port: 8080 }
            periodSeconds: 5
            # The server waits up to 5 seconds for its databases, then logs
            # which one did not answer. By default, Kubernetes gives up
            # after 1 second, and nothing says why.
            timeoutSeconds: 6
          livenessProbe:
            httpGet: { path: /health/live, port: 8080 }
          # Until the server answers, the other probes wait, for up to
          # 24 × 5 = 120 seconds, rather than restart it after 30: as it
          # starts, it opens the connections that its pools keep open,
          # one after another, a few milliseconds each where Postgres is
          # near, up to 5 seconds each where it is slow (section 4).
          startupProbe:
            httpGet: { path: /health/live, port: 8080 }
            periodSeconds: 5
            failureThreshold: 24
          resources:
            requests: { cpu: 100m, memory: 128Mi }
            limits: { memory: 768Mi }
```

- **Stopping.** On SIGTERM, the server answers `/health/ready` with 503 for `APP_SHUTDOWN_DELAY_SECS`, which the image sets to 5, while it still serves every request; then it stops accepting connections, and waits for the requests in flight, and for `APP_REQUEST_TIMEOUT_SECS` and 10 seconds at most for their clients to take the answers ([ADR 0044](../adr/0044-drain-probe-workers-and-name-the-commit.md), [ADR 0147](../adr/0147-close-a-connection-whose-client-takes-nothing.md)). Connections that still wait to be accepted then, up to 512 where every slot is taken, are reset with any request that they have sent, which the proxy answers with an error ([ADR 0163](../adr/0163-let-a-burst-of-connections-wait-to-be-accepted.md)). A client that takes longer loses the rest as the process ends. Kubernetes takes the pod out of its Service as it sends SIGTERM, and the delay covers the seconds that kube-proxy and the ingress take to notice. A load balancer that checks the pods itself needs a delay of at least its check interval times its unhealthy threshold. The workers beside the server are told to stop at the signal, and stop while it drains: the job worker ends the jobs in hand, the ones that send emails included, each within its kind's timeout, 60 seconds by default. Set `terminationGracePeriodSeconds` to 25 seconds more than the longest of these waits, or higher: the delay, plus `APP_REQUEST_TIMEOUT_SECS`, or the longest request of a route that the project adds with `Bento::router`, which no timeout ends, plus 10 seconds; and, while the pod runs the workers, the longest job's timeout. The 25 seconds are for the jobs that the last requests queued, which the process gives the queue 6 seconds at most to take, for the last telemetry, 17 at most, and for saving how each job ended, which takes milliseconds while the database answers. With the defaults that is 85, or 70 with `APP_RUN_WORKERS=false`; Kubernetes' default, 30, is too short. A claim in flight at the signal, and saving how a job ended, wait for the database or the queue to answer, and can outlast the grace period while it is slow; a claim gives up on a RabbitMQ that hangs within 25 seconds. A pod killed sooner loses no queued work, but cuts off the requests it still serves. A job or an email cut short is tried again once its lease runs out, and an email cut short may then be sent twice.

- **More than one replica** needs nothing but Postgres for a sign-out to hold on all of them at once, and for wrong passwords to count together: the list of revoked tokens and the counts of attempts are in the identity module's database ([ADR 0231](../adr/0231-keep-the-list-of-revoked-tokens-in-postgres-without-a-cache-server.md), [ADR 0232](../adr/0232-count-attempts-in-postgres-and-in-each-process-without-a-cache-server.md)). A cache server, `CACHE_URL`, takes both over, and is still what a second replica needs for the rest:
  - **Limits on requests**, `APP_RATE_LIMIT_*` and those of a route. Without one, each replica counts for itself, so a caller gets each limit once for each replica ([KI-96](../product/known-issues.md#known-issues)). Divide each limit by the number of replicas, or limit requests at the gateway in front.
  - **Reading one's own writes**, where a module reads a replica of its database: see below.
  - **The modules' caches.** Without one, each replica keeps its own, and two may give different answers until an entry expires ([guide](cache-what-a-module-reads.md#where-the-entries-live)).
  - **Fewer queries.** Without one, each request with an access token asks the identity module's database whether the token was revoked: one short query, by primary key, which took about as long as asking Redis does.
- **Caches.** Every cache server runs without cluster mode, `CACHE_URL`'s, each `<MODULE>_CACHE_URL`'s and their replicas: Redis or Valkey, or an ElastiCache node-based cluster with cluster mode disabled, not ElastiCache Serverless or MemoryDB. In a cluster of several shards, a cache never keeps a key whose hash slot another shard holds, though no request fails for it; on the identity module's server, requests fail, as below. So to leave cluster mode, move `CACHE_URL` too, not `IDENTITY_CACHE_URL` alone ([ADR 0104](../adr/0104-run-every-modules-cache-server-without-cluster-mode.md)). Where `IDENTITY_CACHE_URL` is unset, moving `CACHE_URL` moves the list of revoked tokens too: set the new server to `maxmemory-policy noeviction`, and follow "Moving the list" below.
- **Switches.** Give the `migrate` Job, `serve` and `work` the same ones, from the image's `app.toml` or one Secret ([section 2](#2-run-it-with-docker)). A Job without a module makes no tables for it, and the pods that have it then stop as they start; a worker without one leaves the module's jobs to the others.
- **Hosts.** Where `APP_ALLOWED_HOSTS` lists the hosts that the server answers for, have it list each name that callers use, such as `api.example.com`, and each by which other services in the cluster call this one, such as `bento`, `bento.shop` and `bento.shop.svc.cluster.local`. A name that is left out gets 421 `request.unknown_host` from the moment that the pods start. The probes need no entry. A proxy in front has to pass on the host that it was asked for, or the list has to hold the one that the proxy sends. nginx sends the name in its `proxy_pass`, unless it has [`proxy_set_header Host $host;`](https://nginx.org/r/proxy_set_header). To see which host a refused request named, start one pod with `RUST_LOG=info,framework::hosts=debug` ([ADR 0242](../adr/0242-answer-only-for-the-hosts-that-a-deployment-lists.md)).
- **Memory for files.** With the files module on, each replica carries `FILES_MAX_UPLOADS` uploads at once, 24 by default, and `FILES_MAX_DOWNLOADS` downloads, 128 by default, and a quarter of each for one caller. However large the file is, an upload takes up to 13 MiB with S3, or where it does not say how large it is, and otherwise 3 MiB with a directory; a download takes up to 1 MiB. A replica with S3 that carried as many of both as it may, while many more uploads waited, took up to 528 MiB, with what the kernel held for it, of the 768 MiB above. Give it more memory before you raise either number, and lower the numbers where there is less ([ADR 0150](../adr/0150-store-uploads-as-they-arrive-a-limited-number-at-once.md), [ADR 0151](../adr/0151-send-downloads-as-the-store-gives-them-a-limited-number-at-once.md)).
- **Memory for connections.** A client that sends a lot, and takes no answers, has the kernel hold up to 0.25 MiB of its requests and 0.25 of its answers, which the limit counts where the nodes run cgroup v2, and the server some 0.15: some 670 MiB for the 1,024 connections of `APP_MAX_CONNECTIONS`, and 128 for the 512 more that may wait to be accepted ([ADR 0153](../adr/0153-hold-little-of-what-the-server-has-not-read.md)). As many wait as are served at once, 128 at least and 512 at most, or fewer where `net.core.somaxconn` is lower: Linux takes the lower of the two ([ADR 0163](../adr/0163-let-a-burst-of-connections-wait-to-be-accepted.md)). What answers of more than 64 KiB, such as long pages, take past that comes on top: 32 MiB for all that GraphQL puts together, and 32 for all that wait for their clients, REST's too. One caller may have a quarter of each. Past that quarter, a request gets a 429, `request.too_many_large_answers`, and past the whole, a 503, `request.at_capacity` ([ADR 0154](../adr/0154-limit-what-large-answers-take.md)). A proxy in front that takes each request whole before it passes it on, and reads each answer as it comes, as nginx does by default, lets no such client through. Without one, all of this, the files above and the four passwords that are hashed at once, 19 MiB each, do not fit into 768 MiB together: give a replica 1.75 GiB, or lower `APP_MAX_CONNECTIONS` to 64. A connection that has closed leaves nothing, unless its client has not taken the very end of its answer, and then some 8 KiB for a minute, which the proxy's limit on each address keeps in bounds ([ADR 0152](../adr/0152-count-a-connection-until-its-client-has-its-answers.md)).
- **Speed over a long way.** Those 0.25 MiB each way are also the most that one connection carries in a round trip, so a client that is 100 ms away, with nothing in between, gets a large file at some 2 MB a second, and sends one at 1.5; one that is 20 ms away does so at 8 and 7.5. The proxy in front makes up for that, if it does as above. Without it, raise `APP_REQUEST_TIMEOUT_SECS`, 30 by default, where you take large files: that is all the time that an upload has, in which some 45 MB come from 100 ms away, and some 7 from 600, as by satellite.
- **Files.** With more than one replica, keep files in S3. A volume belongs to one pod, so a file uploaded through one replica would be missing from the others. A file of more than 10 MiB goes to S3 in parts, which the server has S3 remove when an upload fails. One that ends first, as when it is killed, cannot, and S3 keeps the parts, and charges for them. So where `FILES_MAX_BYTES` is over 10 MiB, give the bucket a [lifecycle rule](https://docs.aws.amazon.com/AmazonS3/latest/userguide/mpu-abort-incomplete-mpu-lifecycle-config.html) with `AbortIncompleteMultipartUpload`, and have a VPC endpoint's policy, if there is one, allow `s3:AbortMultipartUpload` ([ADR 0148](../adr/0148-take-and-give-a-files-content-in-pieces.md)).
- **Reading one's own writes.** With more than one replica of the server and a read replica of the database (`DATABASE_READ_URL`), set `CACHE_URL`, which keeps each caller's window of `DATABASE_READ_YOUR_WRITES_SECS` for every replica of the server: without it, a caller's next list shows their write only on the replica that served it ([ADR 0087](../adr/0087-send-a-callers-reads-to-the-writers-after-they-write.md)). An ACL there must allow the URL's user `GET` and `SET` on `read-your-writes:*`: without `GET`, every signed-in caller's lists read from the writers, and without `SET`, a caller's next list may miss their write, and a warning says which.
- **Revoked tokens in Postgres**, without a cache server for the identity module. Nothing has to be set for them. A restart, a failover, a crash or a restore of that Postgres begins the list again by itself: each access token issued before gets one 401, and its client refreshes. A restart of Bento does not. Two cases Postgres gives no sign of: a virtual machine that was put back to a snapshot of its memory, and a primary that was cut off and replaced, and takes over again without a restart. There, stop every instance of `serve` and `work`, wait a minute, and empty the table, in the identity module's database, before you start them: `DELETE FROM identity.revoked_tokens;` ([RB-07](../product/runbook.md#rb-07-a-dependency-is-down)). Whoever can change that database can take a token off the list, which then works until it expires, so let only the server's own login write there.
- **Revoked tokens on a cache server**, `CACHE_URL` or `IDENTITY_CACHE_URL`. It must not evict keys when it runs out of memory, `maxmemory-policy noeviction`: a revoked token whose entry it evicts works again until it expires ([ADR 0026](../adr/0026-revoke-access-tokens.md), [KI-20](../product/known-issues.md)). Nor may it run in cluster mode: a cluster takes a command on several keys only when they share a hash slot, and the list reads several at once, as the limits on attempts count several, so a cluster refuses both ([ADR 0038](../adr/0038-limit-attempts.md)), and where this server keeps the accounts, `serve` and `work` stop there as they start. They also ask it then whether it may evict keys, and warn when it may, or does not say. ElastiCache and MemoryDB refuse `CONFIG`, so there they warn at every start: check the parameter group instead. The server must also allow `EVAL`, and the commands that the identity module's scripts run, on their keys: `PTTL` and `SET` on `identity:revoked:session:*` and `identity:revoked:principal:*`, at each sign-out and deletion, and `GET`, `INCR`, `PTTL` and `PEXPIRE` on `identity:attempts:*`, at each attempt that the limits count ([ADR 0038](../adr/0038-limit-attempts.md)), and, once `APP_RATE_LIMIT_*` or a route's own limits limit requests, on `server:requests:*`, at each request that a limit counts ([ADR 0084](../adr/0084-limit-requests-to-every-route.md)). `serve` and `work` also run the first script as they start, on one key of each of its two kinds, each for a fresh id and for a second, and stop when the server refuses it on either, naming the variable and what the server answered, such as `NOPERM` ([ADR 0074](../adr/0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md)). Where this server keeps the accounts, they run the second script too, once, on one key of its kind, for a second, and stop in the same way when the server refuses it; behind an identity provider, or with every `AUTH_LIMIT_*` count at `0`, nothing counts attempts, and they do not run it ([ADR 0096](../adr/0096-pause-the-cache-only-when-its-server-does-not-answer.md)). With requests limited, `serve`, which counts them, runs it on one of their keys too, and stops in the same way; behind an identity provider, each instance counts them in its memory, and runs nothing. Where this server keeps the accounts, each request with an access token reads the list, so there they read it as they start too, and stop in the same way when the server refuses that, or its `INFO` names no `run_id`: allow `INFO`, which Redis counts among its `@dangerous` commands, `MGET` on `identity:revoked:*`, and `EVAL`, `GET` and `SET` on `identity:revoked:began` and `identity:revoked:run_id` ([ADR 0099](../adr/0099-begin-the-list-of-revoked-tokens-again-when-its-server-restarts.md)). Once they run, a command that the server refuses fails alone, with 500 for the request that sent it, and is logged, "the cache refused a command; …", with the variable and what the server answered, once every 5 seconds at most; only a server that does not answer within 500 ms, or answers to try again, as while it loads its data or fails over, is skipped, for 5 seconds at a time, and every request with an access token fails meanwhile.
  - **ElastiCache**, node-based, with cluster mode disabled, evicts keys that have a time to live by default (`volatile-lru`), and its default parameter groups cannot be changed: give the cluster a parameter group of its own, with `maxmemory-policy` set to `noeviction` ([parameters](https://docs.aws.amazon.com/AmazonElastiCache/latest/dg/ParameterGroups.Engine.html)). A node-based cluster with cluster mode enabled cannot keep the list.
  - **Redis or Valkey** can keep it, with or without replicas, as long as it runs without cluster mode and with `maxmemory-policy noeviction`: a Redis or Valkey Cluster cannot ([KI-30](../product/known-issues.md#ki-30-the-identity-modules-cache-server-in-cluster-mode)). `CrossSlot` or `Moved` in the error of a `serve` or `work` that stops as it starts, or in `serve`'s log, means that the server runs in cluster mode.
  - **ElastiCache Serverless** cannot keep it: every serverless cache runs in cluster mode, its policy is `volatile-lru`, none of its settings can be changed, and it evicts keys that have a time to live once its data reaches the maximum set for it ([configuration](https://docs.aws.amazon.com/AmazonElastiCache/latest/dg/RedisConfiguration.html), [scaling](https://docs.aws.amazon.com/AmazonElastiCache/latest/dg/Scaling-serverless.html)). Give the identity module a node-based cluster instead, with cluster mode disabled and such a parameter group, through `IDENTITY_CACHE_URL`.
  - **MemoryDB** cannot keep it either, though it uses `noeviction` by default ([parameters](https://docs.aws.amazon.com/memorydb/latest/devguide/parametergroups.redis.html)): every MemoryDB cluster is split into shards, and its endpoint speaks the cluster protocol ([components](https://docs.aws.amazon.com/memorydb/latest/devguide/components.html), [connecting](https://docs.aws.amazon.com/memorydb/latest/devguide/nodes-connecting.html)). Give the identity module a node-based ElastiCache cluster, as above, through `IDENTITY_CACHE_URL`.
  - **A restart, a failover or a restore** of that server, whatever it kept, begins the list again by itself: each access token issued before gets one 401, and its client refreshes ([ADR 0099](../adr/0099-begin-the-list-of-revoked-tokens-again-when-its-server-restarts.md)). So the list needs no persistence, and nothing has to be deleted afterwards, but where the server never stopped and still lacks what was revoked last: a virtual machine that was put back to a snapshot of its memory, or a primary that was cut off and replaced, and takes over again without having copied its replacement's data. Delete `identity:revoked:began` there, as when moving the list ([RB-07](../product/runbook.md#rb-07-a-dependency-is-down)). After a failover, the URL must lead to the new primary, as a primary endpoint or a proxy does: each instance connects again once a replica answers it. While the new primary refuses writes, as with fewer replicas than its `min-replicas-to-write`, a client may refresh once for each instance, and signing in and out fail; on one that has no list yet, such as a new server, every request with an access token fails too. The server's `run_id` shows which run of it answers. Redis and Valkey draw it at random as they start; a service that keeps the same one through a restart or a failover cannot keep the list. Redis says that the `INFO` of Redis Software has [other fields](https://redis.io/docs/latest/commands/info/) than its own: before you rely on such a server, start `serve` against it, and see that the `run_id` changes when it fails over.
  - **Moving the list from a cache server to Postgres**, by unsetting `CACHE_URL` and `IDENTITY_CACHE_URL`: stop every instance of `serve` and `work`, wait a minute, run `DELETE FROM identity.revoked_tokens;` in the identity module's database, then start them. Otherwise, a token that was signed out on the cache server could work again until it expires, where Postgres kept the list less than a day ago. From Postgres to a cache server, take the steps that follow.
  - **Moving the list to a cache server**, through `CACHE_URL` or `IDENTITY_CACHE_URL`, or to another one: stop every instance of `serve` and `work`, wait a minute, delete `identity:revoked:began` on the server they move to, then start them on it. Supply any password through `REDISCLI_AUTH` so others on the machine cannot read it in the command arguments; unset it if there is no password. For a TCP destination, set `URL` to its cache URL without its username, password and `@` separator, and without its query string, from the `?` on: `redis-cli` would read a query left after a host as part of the host's name. Change `valkey://` to `redis://` and `valkeys://` to `rediss://`, keeping the host, port and database. Over TLS (`rediss://`), use the `redis-cli` of Redis 8.12 or later, which checks that the server's certificate names the host it connects to. An earlier one checks only that an authority it trusts signed the certificate, so a machine between you and the server that holds such a certificate for any other name could take the password: run an earlier one only from a machine on the server's own private network. Run `redis-cli -u "$URL" --user "$CACHE_USER" DEL identity:revoked:began` with the configured ACL username in `CACHE_USER`; omit `--user "$CACHE_USER"` if no username is configured. For a Unix socket URL (`unix://`, `redis+unix://` or `valkey+unix://`), on a machine that can access the destination socket, set `SOCKET` to its decoded socket path and `CACHE_DB` to its decoded `db` query parameter, or `0` if absent. Use the decoded `user` and `pass` query parameters for `CACHE_USER` and `REDISCLI_AUTH` when configured, and run `redis-cli -s "$SOCKET" -n "$CACHE_DB" --user "$CACHE_USER" DEL identity:revoked:began`; omit `--user "$CACHE_USER"` if no username is configured. The first instance to start then writes the key again, with the time on its clock, and every token issued before is refused once, and clients refresh. That holds only while the instances' clocks agree to within the minute you waited, as the list already assumes: a token that an instance whose clock ran ahead signed before the stop could carry a later time than the key, and if it was signed out only on the server they left, it would work until it expires. Keep their clocks in sync, as with NTP. Before restarting, run the same command on the writer with `EXISTS` in place of `DEL`. It must print `0`: anything else means that the key is still there, so don't start them, but check `URL` and delete it again. After startup, run the same command with `GET` to check that the value is the Unix timestamp, in seconds, when the first instance began the list again. A failover to a replica that the deletion had not reached needs no more: another run of the server answers there, so the list begins again. If you delete it while instances are running, tokens issued within the relative clock skew before deletion may still work until they expire. Don't roll the change out while instances still run: instances on the two servers would serve at once, and a token signed out through one would still work through the other until it expires ([RB-07](../product/runbook.md#rb-07-a-dependency-is-down)). Deleting the key is what keeps a server that held the list before, and has run since, as on a move back, from missing what was signed out meanwhile: on any other, the list begins again anyway. Deleting `identity:revoked:began` does not reset attempt counts. On a previously used destination, existing `identity:attempts:<hex>` keys remain until their windows expire, and callers who have reached a limit may still be refused until then. `AUTH_LIMIT_WINDOW_SECS` defaults to 900 seconds (15 minutes).
- **Migrations.** Run `migrate` as a Job, with the same image, digest and security context, before each rollout, and on Postgres itself where a [connection pooler](#5-put-a-connection-pooler-in-front-of-postgres) stands in front of it. Where it connects as a role of its own, the Job takes that role's database URLs from a Secret of its own ([two database roles](../product/build-and-deployment.md#two-database-roles)).
- **Workers.** A Deployment for `bento work` takes the same spec, with `args: ["work"]`, and the probes on a port of its own, which no Service exposes. Liveness fails when the job worker, the search for overdue emails or the looks at a [schedule](run-work-in-the-background.md#run-a-job-on-a-schedule) are stuck or have stopped. Readiness fails when a database does not answer, until the job worker's first claim reaches the queue, and whenever its last claim failed, so a rollout of workers that cannot reach the queue stops. While every slot runs a job, the worker claims nothing, and readiness keeps the answer of its last claim until a slot frees, within the longest job's timeout:

  ```yaml
      spec:
        # The longest job may take its kind's timeout, 60 seconds by
        # default; then up to 6 seconds go to the jobs still being
        # queued, and up to 17 to the last telemetry. A try cut short
        # runs again once its lease runs out.
        terminationGracePeriodSeconds: 85
        containers:
          - name: bento-work
            args: ["work"]
            env:
              - name: APP_HEALTH_PORT
                value: "8081"
            readinessProbe:
              httpGet: { path: /health/ready, port: 8081 }
              timeoutSeconds: 6
            livenessProbe:
              httpGet: { path: /health/live, port: 8081 }
              periodSeconds: 10
  ```
- **Checked** on 2026-12-06 with Docker, not in Kubernetes, on an image of this guide's branch: `docker stop` on `serve` got 503 from `/health/ready`, and 200 from `/health/live` and `/graphql`, for 5 seconds, then exit 0; `work` with `APP_HEALTH_PORT=8081` answered 200 on both probes and 404 on the API, and exited 0 on `docker stop`. The `startupProbe` came later, on 2026-12-25, and has not been tried.
- **Unsigned images.** To have the cluster refuse images this workflow did not sign, use an admission policy, such as Sigstore's policy-controller or Kyverno, with the identity from step 1.

## 4. Count the database's connections

Each `serve` or `work` process keeps one pool of connections for each distinct database URL in its settings. A pool of `serve` keeps its minimum open all the time: `serve` opens them as it starts, before readiness first says yes, and every 5 seconds closes those that have ended or give no answer within 5 seconds while nobody uses the pool, as after Postgres restarts or fails over, or while the network to it carries nothing, and opens what is missing, whether the pool is in use or not ([ADR 0136](../adr/0136-keep-each-pools-connections-open.md)). It opens more as queries need them, up to its size, and closes each that has lived 30 minutes as it is given back, one of the pool's every 5 seconds at most, and opens another in its place. `work` and the other commands open connections as they need them, keep none open, and close one that has been idle for 10 minutes, as a pool of `serve` whose minimum is `0` does. `DATABASE_URL` alone makes one pool. `DATABASE_READ_URL`, each `<MODULE>_DATABASE_URL` and each `<MODULE>_DATABASE_READ_URL` makes another when its URL differs from the others.

Each of these variables has another for the size of its pool, with `MAX_CONNECTIONS` in place of `URL`: `DATABASE_MAX_CONNECTIONS`, 10 by default, `DATABASE_READ_MAX_CONNECTIONS`, `FILES_DATABASE_MAX_CONNECTIONS` and so on. Without its own, a replica's pool is as large as its writer's, and a module's as `DATABASE_MAX_CONNECTIONS` says. Each has a third for the pool's minimum, with `MIN_CONNECTIONS`, `DATABASE_MIN_CONNECTIONS` and so on, which goes from one pool to another as the sizes do. Unset, a minimum is its pool's size, so that a pool keeps all its connections open; `0` keeps none, and opens each as a query first needs it. A minimum is at most its pool's size. Variables that name one URL share its pool, so give them one size and one minimum. And set a size or a minimum only where its URL is set: not a replica's in settings of `migrate`'s own, which hold the writers' URLs alone. Otherwise, a command stops as it starts.

For each Postgres server, add up the most that may be open at once:

| Who connects | Connections |
|---|---|
| `serve` and `work`, of the old release and the new one | processes × the sizes of each one's pools on this server, added up |
| `migrate` | 2 for each of its URLs on this server |
| One-off commands, people, backups, monitoring | what you allow them, such as 5 |

The sum must fit in what Postgres takes: `max_connections`, 100 by default, less `superuser_reserved_connections`, 3 by default, and `reserved_connections`, 0 by default ([Postgres](https://www.postgresql.org/docs/current/runtime-config-connection.html)). A managed service may set others: ask it with `SHOW max_connections;`.

- **A start needs two connections** at once to each of its URLs, for a moment, even with a pool of 1, to check what [section 5](#5-put-a-connection-pooler-in-front-of-postgres) asks of a pooler. `migrate` then keeps one.
- **What a pool of `serve` keeps open is open all the time**, at night too: with the defaults, the sum of the first row for `serve`. Postgres keeps a process for each. A pool that nobody uses asks each of its connections for an answer every 5 seconds: two round trips for each. `serve` stops as it starts where Postgres takes fewer than its pools keep open, with an error that names the pool and says how many it opened, so count before a rollout. It opens them one after another, a few milliseconds each where Postgres is near, up to 5 seconds each where it is slow: the `startupProbe` of section 3 gives it 2 minutes. A database that sleeps while no client is connected, as some serverless ones do, never sleeps: set the minimums to 0 there. A pool that keeps fewer opens the others in a flood that keeps the cores busy, where requests that wait for one can fail after 5 seconds ([KI-46](../product/known-issues.md#known-issues)).
- **A rollout counts twice.** A rolling update starts new pods without waiting for the old ones to end ([Kubernetes](https://www.kubernetes.dev/resources/keps/5882/)), and an old one keeps its connections until it exits, within `terminationGracePeriodSeconds`. With an autoscaler, count the most replicas it may start.
- **For example,** the two pods of section 3, on one database: (2 old + 2 new) × 10, then 2 and 5, is 47 of 97. With two pods of `work` as well, it is 87 of 97; with four of each, 167, which does not fit.
- **What is open now** is the sum of the metric `db.client.connection.count` over the processes, and what they may open that of `db.client.connection.limit`, once [metrics are exported](observability.md#what-is-recorded).
- **When it does not fit, make the pools on that server smaller first.** Queries here are short, and requests take turns: 180 requests, 60 at once, took at most 0.71 s with a pool of 1, and 0.48 s with a pool of 10. A pool larger than what Postgres takes is worse than a small one: with 9 connections to be had, 12 of 60 requests failed after 5 seconds with a pool of 20, and none with a pool of 5. When many processes still do not fit, put a [connection pooler](#5-put-a-connection-pooler-in-front-of-postgres) in front.
- **One pool serves nearly every request:** that of the access module's writer, `DATABASE_URL`'s unless the module has a database of its own, since what each caller may do is read there. While it is full, a list of files waits too, even in a database of their own. A replica's full pool holds up only the lists that read there. So shrink the access module's last. Without a cache server, the pool of the identity module's writer serves as many, and is the same one unless either module has a database of its own: each request with an access token asks there whether the token was revoked.
- **Workers share the pools of `serve`,** unless `APP_RUN_WORKERS=false`, and so the connections that it keeps open. Each job holds a connection while its statement runs or waits for a lock, so up to `JOBS_CONCURRENCY` of them, 8 by default. A job that sends an email holds one until its mail server has answered, and [a quarter](../architecture.md#notifications) as many send at once: 2 by default. Keep each pool that jobs and requests share larger than `JOBS_CONCURRENCY`, by what requests need: while 8 jobs waited for a lock, 40 of 200 requests failed in a pool of 8, and none in a pool of 10. Or run `work` in a Deployment of its own, as in section 3, with `APP_RUN_WORKERS=false` on `serve`: its jobs then take no connection from requests.

[RB-07](../product/runbook.md#rb-07-a-dependency-is-down) says how to tell that a pool is full, and what to do. [ADR 0113](../adr/0113-size-each-database-pool-and-run-behind-a-pooler.md) says how these numbers were measured, and [ADR 0136](../adr/0136-keep-each-pools-connections-open.md) why a pool keeps its connections open.

## 5. Put a connection pooler in front of Postgres

A pooler takes the connections of every process, and lends them fewer connections of its own to Postgres. Use one when section 4's sum does not fit. Whichever you use:

- **`migrate` connects to Postgres itself,** never through the pooler. Its Job takes its database URLs from a Secret of its own, as with [two database roles](../product/build-and-deployment.md#two-database-roles). It holds locks in its session, which a pooler that lends its connections for one transaction at a time gives to others. So it stops at once behind one, with an error that names the variable. An earlier release may instead wait for good for a lock that it left on another connection, and so does the next `migrate`, even straight to Postgres ([RB-01](../product/runbook.md#rb-01-deploy-a-new-version-and-apply-migrations) says how to free it).
- **Everything else connects to the pooler:** `serve`, `work` and the other one-off commands, with `DATABASE_RUN_MIGRATIONS=false`. Without it, `serve`, `work` and most of the others migrate as they start, and so stop as `migrate` does.
- **What goes through it takes two connections,** Bento's to the pooler and the pooler's to Postgres, each with a key exchange of its own. To keep it unreadable to a future quantum computer, [both need a post-quantum one](#2-run-it-with-docker).
- **It must keep the prepared statements of its clients apart, by names of its own.** Behind one that does not, a request can run another request's statement, and has deleted another user's orders so. Each command checks this as it starts, and stops if it is not so, with an error that names the variable ([ADR 0125](../adr/0125-refuse-to-start-where-requests-could-run-each-others-statements.md)). The check can miss it, where other clients keep the pooler busy or several share an address, and is not made again: after you change the pooler's version or its settings, restart `serve` and `work`. One refusal is enough to know that a pooler is wrong: stop every `serve` and `work` until it is set right, those of an earlier release too ([RB-07](../product/runbook.md#rb-07-a-dependency-is-down)). Those do not check, and a platform that starts a refused one again each time, as Kubernetes does, may get it past the check by luck.
- **The role that the server connects as says how long a statement waits for a lock:** `ALTER ROLE <role> SET lock_timeout = '2s';`, and then have the pooler replace its connections, as `RECONNECT;` on PgBouncer's console does. Straight to Postgres, each connection asks for that itself, so that while somebody locks a table, only the requests that need it fail ([ADR 0247](../adr/0247-let-a-lock-on-one-table-fail-only-the-requests-that-need-it.md)). Through a pooler that lends its connections for one transaction at a time, it asks for nothing, since the next client would get that too. Each command warns as it starts while the role does not say it. Where `migrate` connects as the same role, give `migrate`'s own URL `options=-c%20lock_timeout%3D0`: else an index that is built while transactions run, or a wait for another `migrate`, ends after 2 seconds.

### PgBouncer

Use 1.26.2 or later: before it, in transaction mode, one user could run SQL as another (CVE-2026-145683, [changelog](https://www.pgbouncer.org/changelog.html)). It keeps the prepared statements of its clients apart from 1.21 on, and by default from 1.24 on.

```ini
[databases]
* = host=postgres.internal port=5432

[pgbouncer]
listen_addr = 0.0.0.0
listen_port = 6432
auth_type = scram-sha-256
auth_file = /etc/pgbouncer/userlist.txt
; Who may use its console: `psql -h <host> -p 6432 -U operator pgbouncer`.
admin_users = operator
; Lends a connection for one transaction at a time.
pool_mode = transaction
; At least section 4's sum for `serve` and `work`: a client past it is
; refused at once.
max_client_conn = 500
; Connections to Postgres, for each pair of user and database. They count
; toward its max_connections, in place of those of `serve` and `work`. A
; process that runs the workers holds up to 2 of them, by default, while
; it sends emails: leave room for requests beside those.
default_pool_size = 20
; Keeps its clients' prepared statements apart, so never 0. This is the
; default.
max_prepared_statements = 200
; By default, connections to PgBouncer are in clear, and its own to
; Postgres may be, or may reach another server.
client_tls_sslmode = require
client_tls_cert_file = /etc/pgbouncer/server.pem
client_tls_key_file = /etc/pgbouncer/server.key
server_tls_sslmode = verify-full
server_tls_ca_file = /etc/pgbouncer/postgres-ca.pem
```

- **The URLs** name PgBouncer, with `?sslmode=verify-full`, and with `&sslrootcert=<file>` where an authority of your own signed its certificate, and need nothing else for PgBouncer. Leave out `statement-cache-capacity=0`, which advice for other clients may suggest: it takes the statements' names away, by which PgBouncer keeps them apart, so the server refuses it. Without `sslmode`, the server asks the same of a PgBouncer on another machine, and stops as it starts where PgBouncer offers no TLS.
- **While 0.2.0 or earlier runs,** and while you may roll back to it, add `ignore_startup_parameters = extra_float_digits`: PgBouncer refuses its connections without that line.
- **What a session needs goes on the role,** not in the URL: PgBouncer refuses a URL with `options=-c%20statement_timeout%3D5s`, while `ALTER ROLE <role> SET statement_timeout = '5s'` works through it, once its connections are replaced, as by `RECONNECT;` on the console of each of its processes. It then holds for every session of the role. So where `migrate` connects as the same one, give `migrate`'s own URL, which goes to Postgres itself, `options=-c%20statement_timeout%3D0`: else a long index build, or a wait for another `migrate`, stops there.
- **A replica** takes a line of its own in `[databases]`, which `DATABASE_READ_URL` names, or its URL names it directly.
- **After a migration that changes the columns that a statement returns,** run `RECONNECT;` on PgBouncer's console, as its [configuration page](https://www.pgbouncer.org/config.html) says. Bento's own migrations only add, and its statements name their columns, so they need none.
- **A post-quantum key exchange** takes no setting here, but a PgBouncer that is built with OpenSSL 3.5 or later, as `pgbouncer --version` says. It then has one for Bento, and asks Postgres first for one, as a 1.26.2 with OpenSSL 3.5.9 did on 2026-12-30.
- **Session mode,** PgBouncer's default, works too, but saves nothing: it lends a connection to Postgres for as long as a pool keeps its own open, and a pool keeps all of them open by default. Statement mode does not work, since the server uses transactions.

`/health/ready` still says whether Postgres answers, since it asks through PgBouncer. A PgBouncer whose own connections are all busy looks to the server like a full pool ([RB-07](../product/runbook.md#rb-07-a-dependency-is-down)).

### RDS Proxy

NOT RUN: this is what AWS's pages, read on 2026-12-23, ask for.

- **It lends each connection for a transaction,** unless the client leaves state in its session, which [pins](https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/rds-proxy-pinning.html) the connection to that client. `serve` and `work` send nothing on AWS's list of what pins, but that list does not mention how the jobs and notifications modules begin some transactions, with `BEGIN; SET LOCAL …` in one message. A project's own statement pins when its text is over 16 KB. Watch the CloudWatch metric `DatabaseConnectionsCurrentlySessionPinned`: when most connections are pinned, the proxy saves little.
- **It may be refused.** AWS [says](https://aws.amazon.com/blogs/database/amazon-rds-proxy-multiplexing-support-for-postgresql-extended-query-protocol) that the proxy keeps each client's prepared statements apart, but not that it gives them names of its own, by which each command tells that a pooler does. If every command stops with that error, connect straight to Postgres.
- **A replica:** for RDS DB instances with read replicas, a proxy serves the writer alone ([limits](https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/rds-proxy.html)), so `DATABASE_READ_URL` names the replica's own endpoint.
- **Its share of `max_connections`** is a setting of its target group, `MaxConnectionsPercent`: leave room beside it for `migrate` and for people.

**Checked** on 2026-12-23, by hand, not in CI, on a debug build of this guide's branch, with PostgreSQL 18.7 and PgBouncer 1.26.2 in Docker:

- **With PgBouncer's settings as above,** but for its names, 200 clients and 5 connections to Postgres: `migrate` ran straight to Postgres. Through PgBouncer, `serve` signed a user up, placed and listed orders over REST and GraphQL, then answered 300 such requests, 60 at once, and ran the jobs that send an email and erase a user.
- **With Postgres paused behind PgBouncer,** `/health/ready` answered 503 after 5 seconds, and 200 once Postgres ran again.
- **With PgBouncer 1.20.1, 1.21.0 and 1.23.1, and with several that share an address,** the server started where they keep prepared statements apart, and stopped where they do not ([ADR 0125](../adr/0125-refuse-to-start-where-requests-could-run-each-others-statements.md)).
- **With `lock_timeout` on the role,** on 2027-01-02, with a release build and PgBouncer 1.26.2: a start warned without it, and not with it. While `access.role_policies` was locked for 12 seconds and 20 requests a second needed it, the others went on, `/health/ready` too. `migrate`, as the same role, waited for the 5 seconds that another session held the migrations' lock only with the `options` above.
- **Not checked:** RDS Proxy and Kubernetes.

## 6. Build it yourself

`docker build --build-arg GIT_COMMIT=$(git rev-parse HEAD) -t bento .` builds from the same pinned base images as a release, and names the commit in the binary's telemetry and Sentry release, as CI and a release do ([name the commit](observability.md#name-the-commit)). Without the argument, the binary names no commit. CI builds and scans the image on every change that can change it. A release, run by a version tag (`git tag v0.1.0 && git push origin v0.1.0`), builds from nothing, scans, publishes and signs ([`release.yml`](../../.github/workflows/release.yml)). The first release of a private repository needs a signing key first, kept in the `release` environment alone: section 7 of the [new project guide](new-project.md#7-protect-the-repository) sets it, and says what a private repository on GitHub Free does instead.

### Compare a release with its source

The signature says which workflow made an image. To see for yourself that the program in it is what the source makes, build the source again on a machine of your own, and compare the two. The same commit should make the same program, bit for bit: the Dockerfile names its compiler by digest, and `Cargo.lock` every crate by its checksum.

With `IMAGE` and `DIGEST` as [section 1](#1-check-the-image) sets them:

```sh
cd "$(mktemp -d)" &&
  git clone --branch v<version> https://github.com/<owner>/<repo> source &&
  docker build --no-cache --platform linux/amd64 \
    --build-arg GIT_COMMIT=$(git -C source rev-parse HEAD) -t bento:rebuilt source &&
  released=$(docker create --platform linux/amd64 "$IMAGE@$DIGEST") &&
  rebuilt=$(docker create --platform linux/amd64 bento:rebuilt) &&
  docker cp "$released:/usr/local/bin/bento" released &&
  docker cp "$rebuilt:/usr/local/bin/bento" rebuilt &&
  cmp released rebuilt && echo "The program is what this source makes"
```

- **What it says.** Only the last line says that the two are the same. When `cmp` says that they `differ`, or that one ends before the other (`EOF on`), check that you built the commit that the provenance names, with `git -C source rev-parse HEAD`. If you did, don't run the image, and report it as [SECURITY.md](../../SECURITY.md) says. After any other error, nothing was compared.
- **Compare the programs, not the images.** An image also records when it was made, so the digests of two are never the same.
- **`--no-cache` starts from nothing,** without the crates that an earlier build compiled, which the Dockerfile keeps between builds.
- **It leaves** the folder that it made, two stopped containers, which `docker rm "$released" "$rebuilt"` takes away, and the image `bento:rebuilt`.
- **It takes time:** 7 to 8 minutes on 4 cores. A release is built for amd64, which a machine of another kind emulates, and that takes longer (Not measured).

**Checked** on 2026-12-25, with Docker 29.10.2 on Linux, on amd64:

- **The same program twice:** two builds of `d3aa5fb` from nothing, 20 minutes apart, made the same one, SHA-256 `d243ef7fd80046f27ac6bb5a421f2f038530504dfb75b226eb424889e18798ce`: `cmp` found no difference. To download the crates there, the build's base image also held the certificate of that machine's proxy.
- **The commands above,** in bash, on small images in place of Bento's: they said that the same program is the same, named the first byte that differs in another, and stopped at a tag and at a digest that were not there.
- **Bento's 0.3.0,** `ddb6b1d`: its source makes a program whose SHA-256 is `df7e256d9adca6468c700b8ffd68605fcc72e51c6c17e73a06af8cffac76d09e`.
- **NOT RUN:** the comparison with a published image, since the machine could not read the registry's files.
