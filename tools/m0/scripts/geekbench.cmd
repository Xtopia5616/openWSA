# crosvm 侧跑 Geekbench 5 的准备步骤（M0 尚未打通：crosvm 的窗口输入还没接，
# 启动 APK 之后需要点击才能开始跑分）。
#
# 前提：
#   - 第二块盘是一张 ext4 镜像，里面放 Geekbench.apk（例如 `mke2fs -d` 生成的
#     gb5.img），用 run-direct.ps1 的 -ExtraBlock 挂进来；
#   - console shell 在 /dev/hvc0 上（见 tools/m0/initrd-bootconfig.py）。
#
# 这一步只做到“装好并启动到首页”，跑分需要窗口输入注入。
wait 20
run getprop sys.boot_completed
run su 0 mkdir -p /mnt/gb
run su 0 mount -t ext4 /dev/block/vdb /mnt/gb
run su 0 ls -l /mnt/gb
run pm install -r /mnt/gb/geekbench5.apk --timeout 600
run cmd package resolve-activity --brief -c android.intent.category.LAUNCHER com.primatelabs.geekbench5
run am start -n com.primatelabs.geekbench5/com.primatelabs.geekbench.HomeActivity
quit
