# TODO

## 微服务基础能力

- [x] 为四个运行单元增加独立 Dockerfile 和 Kubernetes Deployment。
- [ ] 为所有服务补充分布式 Trace，串联 HTTP、Kafka 和数据库调用。
- [ ] 为所有 Deployment 增加 liveness probe 和 readiness probe。
- [ ] 为服务调用和消息消费增加超时、有限重试和死信队列。
- [ ] 增加跨服务集成测试和端到端测试，覆盖完整订单流程。
- [ ] 在 CI 中构建和发布独立服务镜像，并增加自动部署流程。
- [ ] 为 Orders 和 Inventory 拆分独立数据库，移除共享表访问。
- [ ] 增加基于 Pingora 的 API Gateway 示例。

## 业务示例

- [x] 使用 tracing 输出符合 OpenTelemetry 语义的 JSON 日志，开发环境保留可读日志。
- [x] 接入 OpenTelemetry Collector，导出日志、指标和 Trace。
- [x] 增加 Redis 示例接口。
- [x] 增加 Axum WebSocket 示例接口。
- [x] 增加 Kafka 订单流程，Worker 作为消息消费者。
- [x] 增加 PostgreSQL 主从读写分离示例。
- [x] 将主 API、订单 API、订单 Worker 和库存 Worker 拆成独立运行单元。
- [ ] 增加订单超时取消，比较被动轮询、延迟队列和时间轮方案。
- [ ] 增加文件上传和下载，支持大文件分片上传、断点续传和本地 RustFS。
- [ ] 增加视频处理服务示例。
- [ ] 增加数据库集群应用示例，覆盖数据路由和事务约束。
