# Axes

这是一个用于学习微服务、Docker 和 Kubernetes 的 Rust workspace。

用浏览器打开本地的 [Axes 后端源码学习与复习导读](docs/source-guide.html)。从 Axum、JWT、SQLx、Redis、WebSocket 和 gRPC 读到 Kafka、Saga、可观测性与部署。按文件和行号查看源码，展开「Rust 实现解析」复习所有权、泛型和异步执行，再用四种订单场景检验自己的判断。离线阅读与推演无需启动数据库、Kafka 或 Collector。

## 先跑一笔订单

阅读 [订单可靠性与本地追踪实验](docs/order-reliability.md)。第 1–5 阶段覆盖幂等、消息恢复、集成测试、无 Collector 追踪及超时补偿。

首次运行需要应用 [sql/schema.sql](sql/schema.sql)、配置两个 API 共用的 JWT_SECRET，并为开发登录设置 AXES_DEMO_USERS。订单和库存使用新 schema 及 v2 topic，旧数据不会自动导入。保留原有 .env，只按 [.env.example](.env.example) 补缺项。

## Docker 和 Kubernetes 配置联动

源码目录与 Kubernetes 没有直接关系。它们通过镜像连接：

```text
services/... -> Docker image -> Deployment -> Service -> Ingress
```

| 变更 | Docker | Kubernetes |
| --- | --- | --- |
| 修改现有 Rust 源码或依赖 | 不改配置，只重新构建对应镜像 | 不改配置，只重启对应 Deployment |
| 新增可运行服务或 Worker | 新增 Dockerfile，并加入 CI 的 Dockerfile matrix | 新增 Deployment，并加入最近的 `kustomization.yaml` |
| 新增 HTTP API | 同上 | 增加 Service；只有需要从集群外访问时才增加 Ingress 路由 |
| 移动或重命名 Dockerfile | 修改 CI 和文档中的 Dockerfile 路径 | 通常不用改 |
| 修改镜像名 | 修改构建命令中的 tag | 修改 Deployment 的 `image` |
| 修改监听端口 | 检查 Dockerfile 的 `ENV` 和 `EXPOSE` | 修改 Deployment 的 `containerPort` 和 Service 的 `targetPort` |
| 增加环境变量 | 可选默认值放在 Dockerfile | 修改 Deployment；秘密值还要修改 Secret 模板和本地 Secret |
| 修改 Service 名 | 不用改 | 修改调用方地址、Ingress backend 和其他相关引用 |
| 新增 Kubernetes YAML | 不用改 | 必须加入最近的 `kustomization.yaml`，Kustomize 不会自动扫描目录 |
| 仅本地环境需要不同配置 | 不用改 | 在 `deploy/overlays/local` 增加 patch，并登记到其 `kustomization.yaml` |

Worker 通常只需要 Deployment。需要被其他服务调用的 API 需要 Deployment 和 Service。只有需要从集群外访问的 API 才需要 Ingress。

以订单 Worker 为例，修改源码后在仓库根目录更新本地部署。

```sh
docker build -f services/orders/Dockerfile.worker -t axes-orders-worker:dev .
kubectl rollout restart deployment/orders-worker
kubectl rollout status deployment/orders-worker
```

修改 Kubernetes 清单后，重新应用完整的本地 overlay：

```sh
kubectl apply -k deploy/overlays/local
```

完整的本地部署步骤见 [deploy/README.md](deploy/README.md)。
