# 等系统起完，确认 hvc0 上的 console shell 可用，并记录几条命令的时间点。
# 用法：run-direct.ps1 -ConsoleScript <这个文件>（crosvm 已用 initrd-bootconfig.py 把
# androidboot.console 改到 hvc0）
wait 20
run id
run getprop sys.boot_completed
run su 0 id
quit
