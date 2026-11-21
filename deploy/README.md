# 小爱音箱刷机教程（LX06 / OH2P）

> [!IMPORTANT]
> 本仓库当前的目标机型是 **小爱音箱 Pro（LX06）**，实机固件 `1.94.13`；**Xiaomi 智能音箱 Pro（OH2P）** `1.62.2` 最初验证过，构建与刷机流程一致。**其他型号**没有测试，请自行承担刷机风险！🚨

### 准备条件

- 小爱音箱
  - 小爱音箱 Pro（LX06，当前目标机型）
  - Xiaomi 智能音箱 Pro（OH2P）
- 数据线
  - LX06：Micro USB
  - OH2P：Type-C
- 拆机工具（只有 LX06 需要）
  - 薄撬片 / 塑料开壳片
  - 十字螺丝刀

> [!NOTE]
> 注意：数据线不能只是充电线，需要连接到电脑上能传输数据才行。

### 连接电脑

OH2P 可以直接使用 Type-C 数据线通过音响底部的 Type-C 接口连接到电脑，**不需要拆机**。

LX06 机身没有对外的调试接口，必须拆开外壳才能接到主板上的 Micro USB 调试座。

#### LX06 拆机

1. 拔掉电源，静置一会儿再操作。
2. 打开后盖：固定螺丝藏在底部防滑垫/胶圈下面，先用撬片挑起防滑垫并拧下螺丝；外壳其余部分靠卡扣固定，沿接缝逐段撬开，不要单点硬撬，否则会在壳面留下撬痕或撬断卡扣。
3. 外壳分开后先别急着抽主板：板上还连着喇叭线、电源线和按键/LED 排线。排线很短，按住连接器再拔，硬拉会扯断。
4. 找到主板上的 Micro USB 座（调试/烧录口），用数据线连到电脑。
5. 建议经过带外部供电的 USB Hub 或扩展坞连接：刷机过程中设备会反复重新枚举，直连 Mac 端口偶尔会因供电不足认不出设备。

> [!CAUTION]
> 螺丝数量与卡扣位置随生产批次有差异，以实物为准。拆机即失去保修；装回时注意腔体密封和网布对位，否则影响音质。

接好线后，拔掉电源再重新插上，让设备进入 Amlogic 烧录模式，然后在 Mac 上验证已经枚举：

```shell
system_profiler SPUSBDataType 2>/dev/null | grep -i -B2 -A4 '0x7054'
# 或者：ioreg 输出的是十进制，0x7054 = 28756
ioreg -p IOUSB -l -w0 | grep -i 'idVendor' | grep 28756
```

看到 Vendor ID `0x7054`（Amlogic 烧录模式）就说明电脑已经抓到设备。没有的话依次换数据线、换 Hub/端口、再重新拔插电源重试——这跟下面 `identify` 认不出设备是同一类问题。

### 开始刷机

> [!CAUTION]
> 刷机有风险，操作需谨慎。刷机可能会造成设备失去保修资格，变砖无法运行等。请自行评估相关风险，一切后果自负！🚨

首先，按照 [client-patch/README.md](./client-patch/README.md) 使用本仓库重新打包补丁固件，得到 `root-patched.squashfs`。不要直接使用上游预构建的 patched 固件。

然后，下载刷机工具：https://androidmtk.com/download-amlogic-flash-tool

把下载好的刷机工具文件夹解压到桌面，重命名为 `Amlogic_Flash_Tool_v6.0.0`

> [!TIP]
> 如果你是 macOS 系统，请到此处下载[刷机工具和使用教程](./flash-tool/README.md)。
> 本仓库的开发环境就是 macOS，可以直接用 `deploy/flash-tool/flash.sh` 完成同样的三步，跳过下面的 Windows 图文流程：
>
> ```shell
> # 拔掉电源重新插上后立刻执行；能显示芯片、板级和固件版本才算连接成功
> ./flash.sh identify
>
> # 设置 bootdelay 15 / boot0 / saveenv，并立即把启动分区切到 boot0
> ./flash.sh delay
> ./flash.sh switch boot0
>
> # 刷入 system0，路径必须用绝对路径
> ./flash.sh system system0 /绝对路径/root-patched.squashfs
> ```
>
> `identify` 认不到设备时依次检查数据线是否支持数据传输、USB Hub 是否有外部供电、以及是否在重新上电后的几秒内执行命令；必要时加 `--reboot` 让设备重新枚举。

![](./images/driver.jpg)

然后运行 `AMLLogic driver installer.exe` 文件，按照提示安装 USB 驱动。

![](./images/bash.jpg)

安装好驱动后，打开 `/bin` 目录，然后在空白处右键选择使用 [Git Bash](https://git-scm.com/downloads) 打开当前目录。

> [!NOTE]
> 请确认你已经将小爱音箱用数据线连接到了 Windows 电脑，并且安装好了驱动程序。

然后，请按照说明在打开的终端里依次执行以下命令：

```shell
# 🚗 第 1 步：拔掉小爱音箱的电源线，重新插上电源后，立即在终端执行以下命令
./update.exe identify

# 如果显示类似下面的内容，说明小爱音箱已经成功连接到了电脑，可以继续进行下一步
# This firmware version is 0-7-0-16-0-0-0-0

# 否则继续快速重试几次该命令，或者重新拔掉电源上电后重试，直至显示出来版本号。

# ⏰ 第 2 步：设置启动分区和等待时长

# 设置 uboot 启动等待 15s
./update.exe bulkcmd "setenv bootdelay 15"
# 设置 boot0 作为启动分区
./update.exe bulkcmd "setenv boot_part boot0"
# 保存环境变量，使生效
./update.exe bulkcmd "saveenv"

# ⚡️ 第 3 步：刷入 system0
./update.exe partition system0 root-patched.squashfs
# 注意：需要把 root-patched.squashfs 替换成你重新打包得到的补丁固件实际路径
```

> [!TIP]
> 如果你卡在第一步，连接不上设备，可以按照[此教程](https://github.com/idootop/open-xiaoai/issues/6#issuecomment-2815632879)排查问题。

> [!NOTE]
> 提示刷机成功之后，拔掉数据线和电源，重新插电重启小爱音箱即可。
> 如果重启之后小爱音箱没有反应，可以拔掉电源等几分钟再重新上电开机。
> 如果还是没反应，可以重新刷机试试看，或者将启动分区设置成 `boot1` 恢复原系统启动。

### SSH 连接到小爱音箱

刷机成功后，补丁固件默认开启 SSH 功能，`root` 密码就是构建补丁固件时 `.env` 里的 `SSH_PASSWORD`，默认 `open-xiaoai`。

固件里的 SSH 服务是 dropbear，只提供 `ssh-rsa` 主机密钥，而较新的 OpenSSH 客户端默认不再接受 `ssh-rsa` 签名，因此每次连接都要显式加上算法选项：

```shell
ssh -o StrictHostKeyChecking=no \
    -o UserKnownHostsFile=/dev/null \
    -o HostKeyAlgorithms=+ssh-rsa \
    root@你的小爱音箱局域网IP地址
```

> [!NOTE]
> 这三个选项必须逐条内联写在命令里。zsh 不会对变量做词分割，把 `-o ...` 存进变量再展开会被当成单个参数而失败：
>
> ```shell
> # 可用
> ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o HostKeyAlgorithms=+ssh-rsa root@192.168.31.227
>
> # 不可用（zsh）
> OPTS="-o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null"
> ssh $OPTS root@192.168.31.227
> ```

LX06 上还有两点需要注意：

- **免密登录固化不了。** rootfs 是只读 squashfs，`/etc/dropbear/authorized_keys` 写不进去，所以每次连接都要输密码；需要脚本化时可以配合 `sshpass`。
- **`scp` 会失败。** dropbear 不带 `sftp-server`，推文件改用管道：

  ```shell
  cat /tmp/xiaoai-agent.gz \
    | ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o HostKeyAlgorithms=+ssh-rsa \
        root@192.168.31.227 'cat > /data/open-xiaoai/xiaoai-agent.gz'
  ```

> [!TIP]
> 如果刷机之后 SSH 连接不上小爱音箱，请检查：
> - 你设置的启动分区（boot0）是否和你刷写的系统分区（system0）一致（修改启动分区之后，需要 `saveenv` 才会保存生效）
> - 你的电脑和小爱音箱是否处在同一网络环境下（可以更换路由器试试看）
> - 你的内网防火墙是否屏蔽了 22 端口（SSH 默认连接端口）
> - 如果你是自己构建的补丁固件，请检查 SSH 相关的 [patch](./client-patch/patches/01-ssh.patch) 是否生效
> - 连接报 `no matching host key type` 之类的算法错误时，是否漏了 `-o HostKeyAlgorithms=+ssh-rsa`

SSH 连通之后，Agent 的构建、推送和运维步骤见 [../README.md](../README.md) 的安装与日常更新章节。

### 更新系统

小爱音箱有 2 套系统，上面我们只是将 `system0` 刷成了打补丁后的系统。

如果之后你想要更新系统，或者换回原来的系统，将启动分支设置成 `boot1` 重启即可。

>

```shell
# 连接到 SSH 后执行
fw_env -s boot_part boot1

# 或者使用和上面刷机相同的方式
./update.exe bulkcmd "setenv boot_part boot1"
./update.exe bulkcmd "saveenv"
```

### 常见问题

#### Q: 刷机之后，原来的小爱同学和设备操控还能正常使用吗？

本项目会将原生小爱的麦克风输入静音，由 `xiaoai-agent` 接管语音对话流程，用来避免抢麦、抢答和小米云端控制冲突。蓝牙网关等非语音对话服务不应受到影响。

唯一需要注意的是，patch 后的固件关闭了系统更新功能，你可以按照上面的教程随时切换回原厂系统，恢复系统更新。
