# Local Kubernetes

Start OrbStack Kubernetes, then install Traefik once:

```sh
helm repo add traefik https://traefik.github.io/charts
helm repo update traefik
helm upgrade --install traefik traefik/traefik \
  --namespace traefik --create-namespace
```

Build the four local images and apply the application:

```sh
docker build -f services/api/Dockerfile -t axes-api:dev .
docker build -f services/orders/Dockerfile.api -t axes-orders-api:dev .
docker build -f services/orders/Dockerfile.worker -t axes-orders-worker:dev .
docker build -f services/inventory/Dockerfile -t axes-inventory-worker:dev .
kubectl apply -f deploy/secret.local.yaml
kubectl apply -k deploy
```

Deploy one service without applying the others:

```sh
kubectl apply -k deploy/api
kubectl apply -k deploy/orders
kubectl apply -k deploy/inventory
```

Each runtime unit scales independently:

```sh
kubectl scale deployment/axes-api --replicas=2
kubectl scale deployment/orders-api --replicas=3
kubectl scale deployment/orders-worker --replicas=4
kubectl scale deployment/inventory-worker --replicas=2
```

Map the local host name once:

```sh
echo "127.0.0.1 axes.local" | sudo tee -a /etc/hosts
```

Then use:

```text
http://axes.local/api/orders
http://axes.local/api/users
```
