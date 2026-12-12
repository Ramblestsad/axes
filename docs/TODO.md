# TODO

[订单链路与本地追踪实验](order-reliability.md)包含启动、故障实验和验证步骤。

## 已完成

- [x] 四个独立运行单元、Dockerfile、Kubernetes 部署，HTTP 就绪与存活探针。
- [x] 创建订单按用户和请求 ID 幂等，库存扣减、消息重放、终态保护。
- [x] PostgreSQL Inbox、Outbox、失败退避及持久化死信。
- [x] PostgreSQL、Kafka、Redis 集成测试，CI 构建各服务镜像。
- [x] HTTP、Kafka、数据库事务的跨进程 Trace，默认本地输出，按需导出 OTLP。
- [x] 轮询到期订单、取消与库存释放，处理迟到和乱序消息。
- [x] Redis 活动与排行榜、单实例 WebSocket、多连接在线状态、Bakery 读写分离及游标分页。

## 后续独立实验

- [ ] 第 6 阶段：独立数据库、跨副本房间与水平扩容。
- [ ] 第 7 阶段：Pingora API Gateway。
- [ ] 对比轮询、延迟队列与时间轮。
- [ ] 镜像发布与自动部署、Worker 健康检查。
- [ ] 大文件分片上传、断点续传与本地 RustFS。
- [ ] 视频处理服务。
- [ ] 数据库集群路由和事务约束。
