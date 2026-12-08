#!/bin/sh
# 受管部署的守护脚本：current/oams-server 退出后自动拉起，站点可在页面上更新。
#
#   OAMS_HOME=~/.oams ./scripts/oams-run.sh
#
# 约定：
#   $OAMS_HOME/env                 环境变量（数据库地址、密钥、更新源），600 权限
#   $OAMS_HOME/releases/<版本>/    每个版本的二进制
#   $OAMS_HOME/current -> releases/<版本>
#   $OAMS_HOME/logs/               标准输出与错误
#
# 进程退出码 0 = 正常停机，不再拉起；其他退出码（含站内更新的 3）= 立刻重启。
# 开机自启交给 launchd/systemd，见 docs/operations/updates.md。

HOME_DIR="${OAMS_HOME:-$HOME/.oams}"
if [ -f "$HOME_DIR/env" ]; then
  set -a
  # shellcheck disable=SC1090
  . "$HOME_DIR/env"
  set +a
fi
if [ ! -x "$HOME_DIR/current/oams-server" ]; then
  echo "找不到 $HOME_DIR/current/oams-server" >&2
  exit 1
fi
while :; do
  "$HOME_DIR/current/oams-server" "$@"
  code=$?
  if [ "$code" -eq 0 ]; then
    exit 0
  fi
  echo "$(date '+%Y-%m-%d %H:%M:%S') oams-server 退出（$code），0.5 秒后重启" >&2
  sleep 0.5
done
