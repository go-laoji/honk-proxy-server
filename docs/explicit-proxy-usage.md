# 显式代理接入与运行语义

本项目自主实现 Rust HTTP/HTTPS/SOCKS5 核心。honk 只作能力学习参考，不作为依赖。此文对应 T04；供应商 API 提取、健康探测、规则分组及 Linux eBPF 分别由后续任务交付。

## 配置与启动

复制 `configs/hps.proxy.example.toml`，将 upstream 替换为实际供应商端点并启用。静态上游是当前核心验证路径，短效节点须填写供应商实际 `expires_at_unix`；不可将续期后的同一 IP 自动当作原租约延长。

```sh
./target/debug/hps config check configs/hps.proxy.example.toml
./target/debug/hpsd --config configs/hps.proxy.example.toml
./target/debug/hps --output json inbound list
./target/debug/hps inbound stop browser-http
./target/debug/hps inbound start browser-http
```

默认示例只监听本机。需远程接入时在 TOML 明确填写可达的监听地址。管理 API 与 Web 控制台不要求账号、密码或来源权限；代理入口默认无认证，可按入口配置可选的 `[proxy.inbounds.credentials]`（HTTP Basic 与 SOCKS5 RFC 1929 用户名密码认证，不能与 `worker_affinity` 同用）；上游认证由服务端完成。

TOML 初始化新数据目录，之后使用 [配置版本工作流](configuration-usage.md) 修改数据库中的配置。相同监听支持热激活，已有连接使用原代际排空；管理监听、管理 TLS 和日志变化显示等待重启。启动 TOML 的 TLS 相对路径基于文件目录，API 导入相对路径基于数据目录。入口启停立即生效，停止会关闭该入口全部代际的现有连接；运行启停不写回配置。在 `enabled` 值没有变化时，规则等配置热更新保留手动启停覆盖及可复用的监听端口；显式改变 `enabled` 会清除该覆盖。Daemon 重启后按已持久化的 `enabled` 恢复，API 的 `runtime_override` 分别报告本进程手动覆盖与持久配置。

## 浏览器、系统与 curl

HTTP 入口可同时访问 HTTP 和 HTTPS 目标，后者经 CONNECT 保留客户端到站点的端到端 TLS。本项目不解密 HTTPS 正文。

```sh
curl --proxy http://127.0.0.1:17901 http://example.com/
curl --proxy http://127.0.0.1:17901 https://example.com/
curl --proxy socks5h://127.0.0.1:17903 https://example.com/
```

也可配置 `protocol = "mixed"` 的混合入口，在同一端口自动识别 HTTP/CONNECT 与 SOCKS5（含 UDP ASSOCIATE），客户端只需连接同一个地址即可。若入口启用了 `[proxy.inbounds.credentials]`，HTTP/HTTPS 入口校验 `Proxy-Authorization: Basic`（未通过返回 `407 Proxy Authentication Required`），SOCKS5 入口校验 RFC 1929 用户名密码：

```sh
curl --proxy http://proxy-user:secret@127.0.0.1:17904 https://example.com/
curl --proxy socks5h://proxy-user:secret@127.0.0.1:17904 https://example.com/
```

浏览器/系统中填写 HTTP 代理地址与端口，并将 HTTPS 目标设为使用同一代理。Chromium 的策略或 `--proxy-server=http://127.0.0.1:17901` 可选择该入口。系统界面的“HTTPS 代理”有时指 HTTPS 目标使用的 HTTP 代理，不自动代表与代理之间使用 TLS。[Chromium 代理文档](https://chromium.googlesource.com/chromium/src/+/HEAD/net/docs/proxy.md)

HTTPS 代理入口是客户端先与本项目建立 TLS，再发 HTTP/CONNECT。启用示例中的 `browser-https`，提供匹配访问名称的证书链和私钥；客户端须信任签发 CA。curl 的对应形式为：

```sh
curl --proxy https://proxy.example:17902 \
  --proxy-cacert /client/path/proxy-ca.pem https://example.com/
```

上游 HTTPS 代理默认使用公开根证书库验证，可配置额外 CA 和证书名称，不提供跳过验证选项。HTTP/1.1 是本阶段验证的 TLS 代理协议，不宣传 H2/H3。证书是否处于有效期、起止时间通过入口 API/页面展示，校验证书域名、链与信任仍由 TLS 客户端完成。

SOCKS5 仅提供无认证 CONNECT，支持 IPv4、IPv6 和域名。BIND/UDP ASSOCIATE 返回不支持；只提供用户名密码认证方法的客户端收到无可接受方法。`socks5h` 将目标域名交给本项目再传至上游；HTTP/CONNECT 的域名也传至所选上游。本项目当前仅通过系统解析器解析上游端点本身；完整 DNS 策略在 T09。浏览器自身的 DoH、DNS、PAC 和绕过策略可能影响哪些流量进入代理，需按客户端配置判断。

## 为 worker 绑定供应商短效租约

在现有 SOCKS5 入口的配置中加入 `worker_affinity = true`。如果从头配置专用入口，可以使用：

```toml
[[proxy.inbounds]]
id = "patent-socks"
protocol = "socks5"
listen = "127.0.0.1:50943"
worker_affinity = true
```

入口从路由允许的供应商短效租约中选点，沿用已启用的[自动补池](replenishment-usage.md)。组绑定可用于选择供应商。首次分配检查最小剩余寿命，已绑定的 worker 可以把当前节点用到租约实际到期。代理提前失效时也会换节点。已有隧道在租约到期或此 worker 被重新分配时关闭。空闲节点不足时返回 SOCKS5 不可达，客户端可稍后重试。入口只支持 TCP CONNECT，`direct` 动作会返回规则拒绝。

客户端通过 SOCKS5 用户名字段传一个跨连接稳定、不同 worker 之间唯一的标签。密码字段使用任意非空占位值。标签用于内存中的节点绑定，密码内容不参与验证。例如：

```sh
curl --proxy socks5h://worker-a:label@127.0.0.1:50943 https://example.com/
```

`patent-query` 设置 `MOLI_HONK_PROXY_URL=socks5h://127.0.0.1:50943` 后自动生成标签，Moli 子进程重启时仍会沿用原标签。独占覆盖同一个 Daemon 上开启该选项的入口，按供应商端点 IP 或主机名区分，忽略端口。停掉客户端后，绑定最多保留到当前租约到期。普通入口继续按原来的分组策略选点。供应商如果让多个端点共用公网出口，需要在来源侧保证节点出口独立。连接详情以 `worker_lease` 和 `worker_session` 记录选点与复用。

## 选择、失败与资源限制

- 静态节点按轮转游标选择；禁用、过期、剩余寿命不大于准入窗口的节点被排除。此筛选不代表健康探测通过，完整组策略由 T08/T10 交付。
- 没有合格上游时 HTTP/CONNECT 返回 503，SOCKS5 返回网络不可达。不会隐式直连目标。
- 上游握手超时返回 HTTP 504，握手/认证或响应失败返回 502。上游 407 不转成客户端账号挑战；HTTP 转发删除客户端代理凭据、逐跳头并按实际目标生成 Host。CONNECT/SOCKS5 隧道保持不透明，不能也不会修改端到端加密内容里的头部。
- 每次请求/隧道只选一次节点，不因失败换节点重放业务数据；收费 POST 在上游提交后丢失响应也只返回错误。重定向由客户端处理，本服务不自动跟随。
- 全局和每入口连接上限覆盖握手及活跃隧道；满额立即关闭新连接并累计对应限制命中计数，不创建无界等待队列。
- 字节速率是全局/每入口共享的双向业务吞吐上限，0 表示不限。HTTP 请求/响应体和隧道数据使用有界分块与背压，TLS/HTTP 握手开销不计入业务限速。主动限速等待不算空闲；缓冲大小不是整份消息大小限制。
- 握手超时限制 TLS/SOCKS/HTTP 请求头，连接超时包括到上游的 DNS/TCP/TLS/代理握手，空闲超时回收无进展连接。TCP 双向半关闭保留反向响应；停止入口或关闭 Daemon 会取消转发和驱动任务、释放连接额度。
- HTTP Upgrade 显式返回 501；SOCKS5 UDP 和 Linux 透明 UDP 各有独立验收，不由 TCP 测试代替。

`/healthz` 只代表管理进程存活。`/readyz` 为 200 表示至少一个入口运行、HTTPS 入口证书处于有效期且有可准入的配置上游，不代表上游已通过健康探测；配置为空、入口停止、租约到期或正在关闭时返回 503。Linux eBPF 的 compiled/attached/ready 单独报告，显式代理可用不能证明已接管 Linux 流量。

## T19 SOCKS5 UDP ASSOCIATE

SOCKS5 入站现支持 UDP ASSOCIATE，TCP 控制连接拥有 UDP relay 与其全部目标流；来源 IP/端口受关联约束，FRAG 不支持，HTTP/HTTPS 不伪装成 UDP 出口。详细限制和验收见 [协议、订阅与高级分组](protocol-subscriptions-usage.md)。
