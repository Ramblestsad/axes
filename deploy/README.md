# Local Kubernetes

## Environment layout

`deploy/base` is the environment-neutral base. Its worker manifests use the Kubernetes
Service DNS name `kafka`. Database and Redis addresses come from each environment's Secret.
A staging or production overlay should patch image tags, Ingress hosts, resources,
replicas, and environment-specific settings.

`deploy/overlays/local` is the OrbStack-only overlay. It changes external dependency
addresses to `host.docker.internal`. Never put that address in the base Deployment files.
The local Secret template stays at `deploy/secret.local.example.yaml` because it is
applied separately and is not a Kustomize resource.

The local patch files stay directly under `deploy/overlays/local` while there are only a
few of them. Their file names identify the affected service, and `kustomization.yaml`
lists every patch explicitly. Add service subdirectories only when one environment has
enough patches that the flat directory becomes difficult to scan.

## Local deployment

Start OrbStack Kubernetes, then install Traefik once:

```sh
helm repo add traefik https://traefik.github.io/charts
helm repo update traefik
helm upgrade --install traefik traefik/traefik \
  --namespace traefik --create-namespace
```

Confirm that Traefik is ready:

```sh
kubectl rollout status deployment/traefik --namespace traefik
kubectl get ingressclass traefik
```

Run PostgreSQL, Redis, and Kafka as local Docker containers. They do not need Kubernetes
Deployments or Services. Kubernetes pods access their published host ports through
`host.docker.internal`:

```text
PostgreSQL  host.docker.internal:5432
Redis       host.docker.internal:6379
Kafka       host.docker.internal:9092
```

Update the database credentials, database name and published ports in the local Secret to match your environment. The Bakery read replica can use a second PostgreSQL port.

Initialize the target database with [sql/schema.sql](../sql/schema.sql) before starting any pods. For the example see the [local walkthrough](../docs/order-reliability.md). Each worker uses its own schema within the same database. The two APIs read the same JWT_SECRET key from axes-api-config.

Create the local Secret file once with `cp -n deploy/secret.local.example.yaml deploy/secret.local.yaml`. Set JWT_SECRET to the output of `openssl rand -hex 32`. Configure AXES_DEMO_USERS as a JSON object mapping local user IDs to development passwords. Only the local overlay enables demo login. Existing Secret files need these settings too. Do not commit that file.

Build the four local images and apply the application:

```sh
docker build -f services/api/Dockerfile -t axes-api:dev .
docker build -f services/orders/Dockerfile.api -t axes-orders-api:dev .
docker build -f services/orders/Dockerfile.worker -t axes-orders-worker:dev .
docker build -f services/inventory/Dockerfile -t axes-inventory-worker:dev .
kubectl apply -f deploy/secret.local.yaml
kubectl apply -k deploy/overlays/local
```

Confirm the first deployment:

```sh
kubectl get pods
kubectl rollout status deployment/axes-api
kubectl rollout status deployment/orders-api
kubectl rollout status deployment/orders-worker
kubectl rollout status deployment/inventory-worker
```

## Update one service locally

Rebuild only the changed image, then restart only its Deployment. For example:

```sh
docker build -f services/inventory/Dockerfile -t axes-inventory-worker:dev .
kubectl rollout restart deployment/inventory-worker
kubectl rollout status deployment/inventory-worker
```

If a Kubernetes manifest or local patch changes, apply the complete local overlay again:

```sh
kubectl apply -k deploy/overlays/local
```

This operation is idempotent. Kubernetes updates changed resources and leaves unchanged
Pod templates running. Applying the complete overlay does not remove independent scaling.

In a cluster that provides the base Service DNS names, deploy one service group without
applying the others:

```sh
kubectl apply -k deploy/base/api
kubectl apply -k deploy/base/orders
kubectl apply -k deploy/base/inventory
```

Keep axes-api at one replica for the chat exercise. Room history and presence live in the process. Scaling the other deployments is outside this exercise.

Map the local host name once:

```sh
echo "127.0.0.1 axes.local" | sudo tee -a /etc/hosts
```

Then use:

```text
GET  http://axes.local/ready
POST http://axes.local/api/auth/login
POST http://axes.local/api/orders  (Bearer token and Idempotency-Key required)
```

## Future staging and production flow

Keep common resources in `deploy/base`. Add `deploy/overlays/staging` or
`deploy/overlays/production` only when that environment exists. Each environment overlay
references `../../base` and patches only its image tags, Ingress host, replicas, resources,
and environment-specific settings.

Do not copy the local `host.docker.internal` patches into staging or production. Keep
cluster-native dependency names in the base, and put the database and Redis Kubernetes
Service DNS names in the environment Secret. Store real Secrets in the deployment system,
not in Git.

The deployment order is:

```text
build and publish immutable images
-> apply environment Secrets
-> run required database migrations
-> kubectl apply -k deploy/overlays/<environment>
-> wait for each changed Deployment rollout
```
