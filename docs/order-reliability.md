# Axes 订单可靠性与本地追踪实验

先回答一个问题。你在手机上按了一次下单，网络超时后又按了一次，库存到底应该扣几件？

答案取决于第二次请求有没有沿用同一个**下单意图**。网络只知道它发了两次 HTTP 请求，Kafka 只知道它收到了几条消息。业务需要自己定义什么算同一笔订单。这也是下面五个阶段的起点。

- [先跑通一笔订单](#先跑通一笔订单)
- [1 重试与并发](#1-重试与并发)
- [2 集成测试](#2-集成测试)
- [3 失败与重放](#3-失败与重放)
- [4 不用 Collector 看跨进程追踪](#4-不用-collector-看跨进程追踪)
- [5 超时取消与库存补偿](#5-超时取消与库存补偿)
- [其他修复与接口变化](#其他修复与接口变化)

## 先跑通一笔订单

### 切换前须知

这次调整了存储结构、事件格式和身份校验。四个可执行文件需一起更新。建议在一个空的学习数据库开始实验，先让旧版在途订单处理完。

| 位置 | 现在的约定 |
| --- | --- |
| PostgreSQL | 同一个库，Orders 使用 `ordering`，Inventory 使用 `inventory`。Bakery 仍在 `public` |
| Kafka | 命令 `inventory.commands.v2`，结果 `inventory.results.v2`。旧 v1 消息不会被新 Worker 消费 |
| Redis | 仅主 API 使用。活动余量 `demo:claims:42`，领取集合 `demo:claims:users:42` |
| 身份 | 两个 API 使用相同的 JWT_SECRET。只有 development 环境配置了非空演示账号才挂载登录路由 |
| 订单 | 创建需要 Bearer 和 UUID 格式的 Idempotency-Key，详情按 JWT 的 sub 查询主库 |

[初始化 SQL](../sql/schema.sql)不会导入原 public 下的订单、库存或旧消息，也不会删除它们。**切换后原订单不会出现在新接口里。** 已有 .env 和 deploy/secret.local.yaml 应逐项补充，避免直接覆盖。若使用自定义 Kafka 地址，确认 broker 广播给客户端的地址在运行环境内可达。

### 运行步骤

下面使用 macOS、zsh、jq，假设 PostgreSQL、Kafka 和 Redis 已经在本机运行。命令从仓库根目录执行。数据库示例使用本地容器 `pg` 和一个新的学习库，连接用户、口令、端口按本机值设置。也可通过其他 SQL 客户端执行相同的脚本。

```sh
docker exec pg createdb -U postgres axes_lab
docker exec -i pg psql -U postgres -d axes_lab -v ON_ERROR_STOP=1 < sql/schema.sql
docker exec pg psql -U postgres -d axes_lab -c "INSERT INTO inventory.stocks(sku,available) VALUES ('AXE-1',3) ON CONFLICT DO NOTHING"
```

在当前 shell 导出本次实验的配置。程序用 dotenvy 加载文件，已有 shell 变量优先。也可以把这些值一次性填入本地 .env。JWT 密钥只生成一次，两个 API 必须使用同一个值。示例登录账号仅用于本机练习，勿用于共享环境。

```sh
export DATABASE_WRITE_URL='postgresql://postgres:替换为本地密码@127.0.0.1:5432/axes_lab'
export DATABASE_READ_URL="$DATABASE_WRITE_URL"
export REDIS_URL=redis://127.0.0.1:6379/
export AXES_KAFKA_BROKERS=127.0.0.1:9092
export ENVIRONMENT=development RUST_LOG=info AXES_LOG_FORMAT=json
export JWT_SECRET="$(openssl rand -hex 32)"
export AXES_DEMO_USERS='{"alice":"local-demo-only"}'
export AXES_HTTP_ADDR=127.0.0.1:5173 AXES_GRPC_ADDR=127.0.0.1:5273
export ORDERS_HTTP_ADDR=127.0.0.1:8080 ORDER_TIMEOUT_SECONDS=300
export OTEL_SERVICE_NAME='' OTEL_EXPORTER_OTLP_ENDPOINT='' SQLX_OFFLINE=true
cargo build --locked --workspace --bins
mkdir -p logs
./target/debug/axes-api > logs/api.jsonl 2>&1 & api_pid=$!
./target/debug/orders-api > logs/orders.jsonl 2>&1 & orders_pid=$!
./target/debug/orders-worker > logs/orders-worker.jsonl 2>&1 & worker_pid=$!
./target/debug/inventory-worker > logs/inventory.jsonl 2>&1 & inventory_pid=$!
```

等待两个就绪接口都返回 204。Kafka 禁用了自动建 topic 时，先创建上表的两个 topic。若本机还有旧的 AXES_KAFKA_COMMAND_TOPIC 或 AXES_KAFKA_RESULT_TOPIC 设置，确认它们指向本次实验的 v2 topic。

```sh
curl -i http://127.0.0.1:5173/ready
curl -i http://127.0.0.1:8080/ready
token=$(curl -fsS http://127.0.0.1:5173/api/auth/login \
  -H 'Content-Type: application/json' \
  -d '{"client_id":"alice","client_secret":"local-demo-only"}' | jq -er .access_token)
key=$(uuidgen)
url=http://127.0.0.1:8080/api/orders
curl -fsS -D logs/create.headers -o logs/create.json "$url" \
  -H "Authorization: Bearer $token" -H "Idempotency-Key: $key" \
  -H 'Content-Type: application/json' -d '{"sku":"AXE-1","quantity":1}'
jq . logs/create.json
id=$(jq -er .id logs/create.json)
curl -fsS -H "Authorization: Bearer $token" "$url/$id" | jq .
```

首次创建返回 201 和 Pending，表示订单与待发消息已一起提交。稍后重查详情，库存充足时应为 Confirmed。首次启动 Kafka 消费组可能需要几秒。保存这些变量，下面的实验会复用。结束全部实验后在同一个终端运行 `kill "$api_pid" "$orders_pid" "$worker_pid" "$inventory_pid"` 停止本次启动的进程。

## 1 重试与并发

### 一个订单有四种 ID

| ID | 谁生成 | 哪些动作会复用它 |
| --- | --- | --- |
| Idempotency-Key | 请求方 | 同一用户重试同一次下单 |
| order_id | Orders API | 该订单的预留、回执、取消与释放 |
| message_id | 事件生产方 | 同一条 Outbox 记录重发，或同一条 Kafka 消息被重新投递 |
| trace_id | 请求入口或上游 | 同一次执行经过的多个服务。两次 HTTP 重试可以有不同 trace_id |

**原来的问题** 创建请求每次都生成新订单和消息 ID。数据库已经提交但响应丢失时，下一次 POST 会再次触发扣减。Inbox 只能认出相同的消息 ID。

**解决方法** [创建事务](../services/orders/src/store.rs)用数据库的 `UNIQUE(owner_id, request_id)` 仲裁并发写入。首次创建才写 Reserve 命令。重复请求读取原订单，比较规范化后的 SKU 和数量。相同返回 200，内容不同返回 409。相同的商品可以购买多次，每次新购买使用新键。缺少键或格式错误返回 400。

**动手试** 重复执行上面的 curl POST，保留原 key，比较两次订单 ID。把 quantity 改成 2 再试，去掉 curl 的 -f 选项观察 409。最后换一个新 key，才会得到新订单。

### 最后一件库存归谁

[库存处理](../services/inventory/src/store.rs)在同一事务内写入 Inbox、预留记录、库存变更和结果 Outbox。对正数量使用一条条件 UPDATE。

```sql
UPDATE stocks SET available = available - $2
WHERE sku = $1 AND available >= $2
```

若先读取余量再由 Rust 判断，两笔交易都可能读到最后一件。这里由数据库在更新时检查余量。命中一行表示成功，未命中返回 InsufficientStock。SKU 不存在也按库存不足处理。HTTP 和 Kafka 两个入口都检查数量，防止负数通过减法增加库存。

同一条消息投递两次由 Inbox 主键挡住。新消息 ID 再次要求预留同一个订单时，`reservations.order_id` 又提供了一层业务约束。两者各自解决一种真实的重复。

## 2 集成测试

**为什么原来的单测会漏掉问题** 序列化来回相等、状态枚举转换正确，并不能证明 PostgreSQL 的约束生效，也不能验证一条消息经过 Kafka 后还能被下一端正确解析。

| 位置 | 覆盖内容 |
| --- | --- |
| [订单集成测试](../services/orders/tests/workflow.rs) | 请求并发、归属校验、争抢最后一件、同消息重放、冲突终态、取消与释放乱序、失败退避、坏消息和完整 Kafka 往返 |
| [Redis 测试](../services/api/src/tests/hot.rs) | 空活动、首次领取成功、重复领取、库存耗尽、真实 TTL |
| [聊天室测试](../services/api/src/tests/chat.rs) | 成员、版本、历史上限、同一用户多标签页 |
| [CI](../.github/workflows/ci.yml) | 格式、严格 Clippy、单元测试、临时服务集成测试、镜像构建和 Kustomize 渲染 |

普通测试无需启动外部服务。下两条带 ignored 的命令单独运行外部集成测试。请使用**全新的空测试库、空 Redis 库和隔离 Kafka**。测试会写数据并保留现场。重复测试换空库即可。不要指向正在运行的业务服务。

```sh
SQLX_OFFLINE=true cargo test --locked --workspace --all-targets
AXES_TEST_REDIS_URL=redis://127.0.0.1:6379/15 \
  cargo test --locked -p axes-api --lib redis_claim -- --ignored
AXES_TEST_DATABASE_URL='postgresql://postgres:替换为测试密码@127.0.0.1:5432/axes_test' \
AXES_TEST_KAFKA_BROKERS=127.0.0.1:9092 \
  cargo test --locked -p axes-orders --test workflow -- --ignored
```

订单测试会检查库名以 `_test` 结尾，自动执行建表 SQL。Kafka 测试使用随机 topic 名，需要允许自动建 topic。事务和乱序测试直接调用处理函数，最后一笔订单通过真实 Kafka 传递。常规测试列表里两项 ignored 是显式分组，CI 会另外执行。

## 3 失败与重放

### 为什么存了 Outbox 还会卡住

旧代码会立即放开失败记录，按 ID 重新选前 50 条。最早的 50 条如果持续失败，第 51 条始终没有机会。两个 Worker 以前还分别维护重复 SQL，容易只修到一侧。

现在 [共享消息运行时](../crates/service-runtime/src/messaging.rs)统一了发布、领取、退避和消费规则。两个模块的表结构相同，连接池启动时分别指定 search_path。SQL 操作各自 schema 内的表，业务事务仍在各自的 store.rs 里。

| 情况 | 新的行为 | 留下的证据 |
| --- | --- | --- |
| 领取一批 | 每 500 ms 取最多 50 条已到期记录，SKIP LOCKED 跳过其他事务正在处理的行，预留 5 分钟 | available_at |
| Kafka 发送失败 | 第一次延迟 1 秒，此后按 2、4、8 秒增长，最长 256 秒。保留待发记录 | attempts、last_error |
| Broker 已收到，数据库标记之前退出 | 租期后允许重发，收件端通过 Inbox 去重 | 相同 message_id |
| 不能解码、非法数量、找不到订单或回执冲突 | 保存原始字节、原因、topic、partition 和 offset，再申请提交消费位置 | dead_letters |
| 业务处理报错 | 先等待 250、500、1000 ms 各重试一次，仍失败则持久化隔离 | 日志及 dead_letters |
| 隔离记录也无法写入 | 保留当前消费位置，等待 3 秒后再试。此时同一消费循环后续消息也会等待 | cannot persist failed record |

这里是至少一次投递。数据库事务和 Kafka offset 没有跨系统原子提交，处理代码必须容许重复。停止 Worker 会中断未完成的批次，未标记成功的记录可能等到租期结束才恢复。默认订单超时也是 5 分钟，故障期间的订单可能先走取消。这是当前学习版本的取舍。

### 怎样排查订单一直 Pending

先用实际订单 ID 替换下面的参数，在 psql 里执行。预期顺序是订单创建 → 命令发布 → 库存决定 → 结果发布 → 终态提交。

```sql
\set oid '替换为订单 UUID'
SELECT id, status, failure_reason, expires_at FROM ordering.orders WHERE id = :'oid';
SELECT message_id, published_at, attempts, available_at, last_error
FROM ordering.outbox WHERE order_id = :'oid';
SELECT state, quantity FROM inventory.reservations WHERE order_id = :'oid';
SELECT message_id, published_at, attempts, available_at, last_error
FROM inventory.outbox WHERE order_id = :'oid';
SELECT topic, partition_id, message_offset, reason FROM inventory.dead_letters
UNION ALL
SELECT topic, partition_id, message_offset, reason FROM ordering.dead_letters;
```

如果消息已经发布而对端没有业务记录，检查消费者日志和死信。定位并修复根因后，**仅对已确认需要重放且内容有效的原始消息**，在发送方按 message_id 重新开放该条 Outbox。下面是库存命令的例子，库存结果则改用 inventory.outbox。

```sql
\set mid '替换为已核对的消息 UUID'
UPDATE ordering.outbox SET published_at = NULL, available_at = now()
WHERE message_id = :'mid' AND published_at IS NOT NULL
RETURNING order_id, message_id;
```

重放不生成新 ID，已成功处理的消息会被去重。原始 JSON 已损坏时，重复发送同一份错误内容无法修复它。先纠正生产方，再根据业务记录核对处理方式。不要手动清空 Inbox。死信表含原始业务字节，避免拷贝到公开日志。

## 4 不用 Collector 看跨进程追踪

**可以学到什么** OpenTelemetry SDK 在本机创建 Span，传播上下文并在 JSON 日志里显示 trace_id、span_id 和服务名。保持 OTEL_EXPORTER_OTLP_ENDPOINT 为空就不会创建导出器。无需启动 Tempo、Collector、Grafana。没有集中存储、图形化瀑布图或跨机器查询，数据库部分记录业务事务跨度，没有记录每一条 SQL 的参数。

**为什么以前追不下去** HTTP 返回后，Worker 在另一个进程、另一个时刻才领取 Outbox，原请求的内存上下文早已结束。只把 Trace 放在 HTTP header 里，跨过数据库就丢了。

```text
POST /api/orders  ── 返回 X-Trace-Id
  └─ db.create_order ── 保存 traceparent 到 ordering.outbox
      └─ orders-worker 提取父上下文 → 写入 Kafka header
          └─ inventory-worker 提取 header → db.inventory
              └─ inventory.outbox 保存当前 traceparent
                  └─ inventory-worker 发布结果 → Kafka header
                      └─ orders-worker 消费 → db.apply_result
```

[HTTP 中间件](../crates/service-runtime/src/observability/http.rs)在完成事件发生时重新进入请求 Span。[追踪工具](../crates/service-runtime/src/observability/trace.rs)使用 W3C traceparent 传递父上下文。订单本身也保留初始上下文，因此取消扫描能继续同一条 Trace。JWT 和身份数据不放入 traceparent。

从首次 POST 的响应头取出 trace ID，按时间排序。重试请求会产生自己的 Trace，所以最好保留原始响应头。后续详情请求也各有独立的 Trace。

```sh
trace_id=$(awk 'tolower($1)=="x-trace-id:" {print $2}' logs/create.headers | tr -d '\r')
grep -h '^{' logs/*.jsonl | jq -r --arg id "$trace_id" '
  select(.trace_id==$id) |
  [.timestamp,.resource["service.name"],.body,.span_id] | @tsv' | sort
```

下面是本次独立进程实测的一笔订单，省略了部分字段。三进程共 10 条事件，trace_id 一致。注意 HTTP 完成时库存处理尚未开始。

| 相对时间 | 进程 | 事件 |
| ---: | --- | --- |
| 0 ms | orders-api | db.outbox.enqueue |
| 2 ms | orders-api | db.order.created，随后 http request completed |
| 573 ms | orders-worker | kafka.published |
| 2609 ms | inventory-worker | kafka.received |
| 2613 ms | inventory-worker | db.outbox.enqueue |
| 2620 ms | inventory-worker | db.inventory.committed |
| 3089 ms | inventory-worker | kafka.published |
| 3591 ms | orders-worker | kafka.received |
| 3606 ms | orders-worker | db.order.finalized，Confirmed |

这是一次含消费组启动的本机实验，不能当成性能基准。进程启动日志没有请求上下文，trace_id 为空是正常现象。排查时先看 RUST_LOG 是否为 info。现在即使日志被过滤，Trace 上下文仍然传播。单独为一个进程设置 OTEL_SERVICE_NAME 可以覆盖默认服务名，四个进程共用同一个名字会让日志难以区分。

附带修复了 gRPC 完成事件作用域、错误 Span 的实际状态和未匹配 HTTP 路由的高基数标签。以后若启用 OTLP HTTP，通用地址交由 SDK 为 traces 和 metrics 分别生成路径。此次未连接外部导出端。

## 5 超时取消与库存补偿

### 为什么不能只把 Pending 改为 Cancelled

库存可能早已扣减，成功回执仍在 Kafka 或库存 Outbox。订单如果只改状态，用户看到取消，库存却少了一件。反过来，如果每次取消都直接给库存加一，没扣过的订单就会凭空增加库存。

**订单侧** [Orders Worker](../services/orders/src/bin/orders-worker.rs)每秒扫描一次，每批最多 50 笔。默认 300 秒到期，可在创建订单前用 ORDER_TIMEOUT_SECONDS 调整。到期判断使用 PostgreSQL 时间。扫描和消费结果都锁住同一订单行。回执抵达时也检查截止时间，避免越过截止时间、却赶在下一轮扫描前被确认。取消与 Release 命令必须一起提交。

```text
Pending ── 截止前收到 Reserved ────────────→ Confirmed
        ├─ 截止前收到 InsufficientStock ───→ Rejected
        └─ 到期 ─────────────────────────→ Cancelled + Release
```

**库存侧** Release 表示撤销这笔订单的预留，操作依据是实际预留记录。

| 先收到什么 | 接着收到什么 | 最终效果 |
| --- | --- | --- |
| Reserve 扣减成功 | Release | 恢复该订单实际预留的数量，记录 Released |
| Release | Reserve | 先记 Released，迟到的 Reserve 不扣库存 |
| Reserve 库存不足 | Release | 没有扣减，无需恢复 |
| 已经 Released | 另一条 Release | 不会再次增加库存 |

### 故意让 Worker 晚启动

在独立学习环境里，先停止本次实验的库存 Worker。只重启 Orders API 并缩短新订单期限，保留原有 Orders Worker，让它负责扫描。

```sh
kill "$inventory_pid" "$orders_pid"
wait "$inventory_pid" "$orders_pid"
ORDER_TIMEOUT_SECONDS=2 ./target/debug/orders-api >> logs/orders.jsonl 2>&1 & orders_pid=$!
```

就绪后执行 `key=$(uuidgen)`，重新运行开头的 POST 并更新 id。等待约 4 秒再查询，预期 status.label 为 Cancelled，failure_reason 为 timeout。然后恢复库存处理。

```sh
./target/debug/inventory-worker >> logs/inventory.jsonl 2>&1 & inventory_pid=$!
```

再次查询订单和 inventory.reservations。本次延迟启动实测，SKU 42 原有 2 件，订单先取消，库存进程随后先收到 Reserve，再收到 Release，最终为 **Cancelled、Released、可用 2 件**。迟到的 Reserved 回执没有覆盖终态。反向乱序由集成测试单独覆盖。注意实验后恢复正常的超时时间。

选择数据库轮询是因为已有持久化截止时间和索引，进程重启后仍然可以补扫。代价是约一秒的扫描粒度与批次排队。只有在实际积压或精度要求提高后，才有必要进一步比较延迟队列和时间轮。

## 其他修复与接口变化

| 原问题 | 为什么会发生 | 现在怎么处理 |
| --- | --- | --- |
| [活动库存](../services/api/src/handlers/stat/hot.rs)被订单覆盖 | 两边都使用 demo:stock，活动还允许客户端初始化数量 | 删除 Inventory 的 Redis 回写和依赖。活动改用专用前缀，由服务端准备库存。领取依据 JWT 的 sub，忽略客户端的 user_key 和 initial_stock |
| 单次加分能让整榜消失 | EXPIRE 对整张有序集合生效，旧版客户端可以设置 0 | 固定为最后写入后 7 天过期，客户端不能传 ttl_seconds。加分和续期在一个 Redis 事务内完成。这是空闲清理，持续活跃的榜单会保留历史分数 |
| 每个请求单独建 Redis 连接 | 共享的是 Client，实际连接在 handler 里获取 | 共享支持重连的 ConnectionManager，请求只克隆句柄 |
| [Bakery](../services/api/src/handlers/bakery/mod.rs)写入占用连接过早 | JSON 还没读完就持有连接，池容量只有 5 | 解析完再把池交给 SQLx。更新和详情找不到记录返回 404，删除保留幂等。游标页与 Top N 都最多 100 条 |
| 注册会 panic，登录用户与全局注入用户没有可靠关系 | 示例凭据、内置签名密钥和固定 CurrentUser 混在业务代码里 | 下线未实现的注册，删除全局伪用户。两个 API 启动检查密钥至少 32 字节。演示登录仅供本地，令牌有效 1 小时。不会提供生产账号管理 |
| [聊天连接](../services/api/src/handlers/chat/mod.rs)可以声明任意身份 | 从 URL 读取用户 ID | 建立连接后 5 秒内第一条文本帧发送登录返回的原始 access_token。服务端验证后发送 connected。之后使用原有 JSON 命令 |
| 多个标签页重复上线、关一个就离线 | 在线成员和网络连接混用 | 同一用户只展示一次，最后一个连接退出才广播离开。按连接保留消息投递 |
| 慢端内存增长 | 最近 20 条限制只适用于房间历史，发送队列没有上限 | 每连接队列 64 条，满时断开慢端。单次写入超时 10 秒。协议、房间状态和 WebSocket 调度分文件管理 |
| 构建结果不易复现 | 忽略锁文件，CI 只做 Dockerfile 静态检查 | 锁定 Cargo.lock，CI 构建四个镜像。排除嵌套的本地 Secret、日志、.env、索引。两个 HTTP 服务增加数据库就绪检查和 TCP 存活检查 |

### 验证活动与订单解耦

在一次性 Redis 环境预置一份活动库存。下例假设容器名为 redis。使用全新的活动编号或空库，避免之前的领取记录影响实验。

```sh
docker exec redis redis-cli SET demo:claims:42 4 NX
curl -i -X POST -H "Authorization: Bearer $token" http://127.0.0.1:5173/api/hot/stock/42/claim
docker exec redis redis-cli GET demo:claims:42
```

第一次成功后剩 3，同一用户再次领取返回 409。给 PostgreSQL 里的 SKU 42 单独下单，活动余量应仍为 3。该示例展示两份独立库存，实际共享库存的业务应汇聚到同一扣减入口。

### 练习范围

当前版本保持同一 PostgreSQL 实例、同一数据库，聊天室仅支持单进程。演示用户和 /api/users 占位响应只用于学习。没有实现跨副本房间、物理分库或 Pingora 网关。CI 镜像构建不会自动发布和部署。
