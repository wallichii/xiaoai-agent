# OpenXiaoAI Patch

> [!CAUTION]
> 刷机有风险，操作需谨慎。请勿下载使用不明来历的固件！

小爱音箱补丁固件制作流程（当前目标机型 LX06，同时支持 OH2P）：

- 固件提取（登录小米账号获取 OTA 链接）
- 开启固化 SSH（支持自定义登录密码）
- 禁用系统自动更新（系统更新后需要重新刷机打补丁）
- 添加开机启动脚本 `/data/init.sh`（方便执行一些初始化脚本）

## 获取原始固件

本项目必须使用当前仓库重新打包补丁固件，不要直接使用上游 Open-XiaoAI 预构建的 patched 固件。

本仓库当前的目标机型是小爱音箱 Pro（LX06），在固件 `1.94.13` 上实机验证通过；Xiaomi 智能音箱 Pro（OH2P）固件 `1.62.2` 同样支持。其它固件版本需要自行确认 rootfs 布局和补丁是否仍然适用。

构建脚本会按小米账号里设备的 `hardware` 字段校验机型，只接受 `LX06` 和 `OH2P`；机型不匹配时会打印可用设备列表（`name` 和 `miotDID`），把其中一项填进 `.env` 的 `MI_DID` 即可。

原始固件由构建脚本通过小米 OTA 接口获取，生成补丁固件时会自动应用本仓库的 patch。

> [!NOTE]
> 默认 SSH 登录密码为 `open-xiaoai`，如需修改请自行制作固件。

> [!IMPORTANT]
> 请下载和你当前小爱音箱版本一致的固件，跨版本刷机可能会出现未知错误，导致设备变砖。
> 本仓库实机验证的版本是 LX06 `1.94.13` 与 OH2P `1.62.2`，不在这两个版本上的设备请先自行评估补丁兼容性。

> [!CAUTION]
> 新版本固件可能存在变化，导致补丁失败、刷机失败或设备变砖，请自行评估风险。

## 制作固件

你可以按照下面的 2 种方法，制作自定义固件。

### 基础配置

修改 `.env.example` 文件里的配置，然后重命名为 `.env`。

```shell
# 你的小米账号/密码
MI_USER=23333333
MI_PASS=xxxxxxxxx

# 音箱在米家 APP 里的设备名称或 miotDID，用于在账号里定位设备
# 例如 LX06 在米家里可能显示为“小爱音箱 Pro”，OH2P 显示为“Xiaomi 智能音箱 Pro”
# MI_DID=LX06
# MI_DID=小爱音箱 Pro
MI_DID=Xiaomi智能音箱Pro

# 你的 SSH 登录密码（默认为 open-xiaoai）
SSH_PASSWORD=open-xiaoai
```

### 1. 使用 Docker 打包固件（推荐）

为了能够正常编译运行该项目，你需要安装以下依赖：

- Docker：https://www.docker.com/get-started/

> [!NOTE]
> Windows 系统请在 [Git Bash](https://git-scm.com/downloads) 终端中运行以下命令。

> [!TIP]
> 如果你是 Apple Silicon 芯片，请先在 Docker Desktop - Settings - General - Virtual Machine Options 中打开 Apple Virtual framework 选项，然后开启 `Use Rosetta for x86_64/amd64 emulation on Apple Silicon`

```shell
# 克隆代码
git clone https://github.com/stevenjoezhang/xiaoai-agent.git

# 进入当前项目根目录
cd xiaoai-agent
cd deploy/client-patch

# 构建当前仓库的打包镜像
docker build --platform linux/amd64 -t xiaoai-agent-client-patch .

# 使用当前仓库镜像进行构建
docker run -it --rm \
    --platform linux/amd64 \
    --env-file $(pwd)/.env \
    -v $(pwd)/assets:/app/assets \
    -v $(pwd)/patches:/app/patches \
    xiaoai-agent-client-patch

# ✅ 打包完成，固件文件已复制到 assets 目录...
# /app/assets/mico_all_92db90ed6_1.88.197/root-patched.squashfs
```

### 2. 本地构建（macOS、Linux）

为了能够正常编译运行该项目，你需要安装以下依赖：

- Python 3.x：https://www.python.org/downloads/
- Node.js 22.x: https://nodejs.org/zh-cn/download
- squashfs-tools：macOS 可执行 `brew install squashfs`，Linux 请使用发行版包管理器安装 `squashfs-tools`

```bash
# 克隆代码
git clone https://github.com/stevenjoezhang/xiaoai-agent.git

# 进入当前项目根目录
cd xiaoai-agent
cd deploy/client-patch

# 安装依赖
npm install

# 打包固件
npm run build

# ✅ 打包成功后，原始固件和补丁固件会保存在 assets 目录下
```

> [!TIP]
> 如果你想要更进一步的定制自己的固件，可以参考 `src/build.sh` 脚本里的构建流程：在提取固件后自行修改固件内的脚本、配置和应用程序，然后重新打包即可。

## 机型差异

打包参数按 `assets/.model`（由小米账号里设备的 `hardware` 字段大写后写入，取值 `LX06` 或 `OH2P`）分流，两个机型的差别如下。

| 项目 | OH2P | LX06 |
| --- | --- | --- |
| 固件目录前缀 | `mico_all_155d1318b_*` | `mico_all_92db90ed6_*` |
| squashfs block size | 沿用原厂镜像探测值 | 固定 512K |
| 打包 flags | `-always-use-fragments -no-exports` | 保留 export 表、不使用 fragments，贴近原厂镜像特征 |
| 镜像体积上限 | 硬编码 `0x02800000` | 以原始 `root.squashfs` 体积为准（分区容量未验证） |

`patches/` 下的四个补丁（`01-ssh`、`02-login`、`03-ota`、`04-start`）对两个机型一视同仁，分别改写 `etc/init.d/dropbear`、`etc/shadow` + `etc/inittab` + `etc/pam.d/common-auth`、`bin/ota` + `bin/flash.sh` + `etc/init.d/wireless`、`etc/rc.local`。`src/patch.sh` 之后还会尝试应用可选的 `patches/LX06/` 或 `patches/OH2P/` 目录，目前仓库里没有这两个目录，也就是说没有任何按机型分流的补丁。

LX06 之所以改用 512K 块：本机 `mksquashfs` 压缩率略低于原厂构建，沿用 128K 会让补丁镜像比原厂更大，而 LX06 的分区容量未经核实，不能冒超限的风险。内核 4.9 的 squashfs 支持到 1MB 块，512K 是安全范围。

解包侧还有一个非 root 用户的坑：`unsquashfs` 以普通用户身份运行时无法 `mknod` 创建 `dev/console`，会返回非零退出码。`src/extract.sh` 用 `-no-exit-code` 容忍这个结果，`dev/console` 由 `src/squashfs.sh` 的 `-p "dev/console c 600 0 0 5 1"` 在打包时重建，因此不影响产物。

## 高级选项

### 1. 自定义启动脚本

默认修改后的补丁固件，会将 `/data/init.sh` 文件作为启动脚本，开机时自动运行。如果你需要自定义开机启动脚本，可自行创建和修改该文件。

示例：

```bash
#!/bin/sh

/usr/sbin/tts_play.sh '初始化成功'
```
