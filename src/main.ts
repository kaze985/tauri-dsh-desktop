import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";

interface ShellStatus {
  phase: "loading" | "error" | "setup" | "stopped";
  code?: string;
  message?: string;
  detail?: string;
  log_path?: string;
}

interface StoppedInfo {
  message: string;
  detail?: string;
  log_path?: string;
}

const $ = (id: string) => document.getElementById(id) as HTMLElement;

const views = {
  loading: $("view-loading"),
  error: $("view-error"),
  setup: $("view-setup"),
  stopped: $("view-stopped"),
  close: $("view-close"),
};

function show(view: HTMLElement) {
  for (const v of Object.values(views)) v.classList.toggle("hidden", v !== view);
}

function friendlyCode(code: string): string {
  const map: Record<string, string> = {
    "port-occupied": "端口被占用",
    "spawn-failed": "进程启动失败",
    "startup-timeout": "启动超时",
    "install-failed": "安装失败",
    "upgrade-failed": "升级失败",
    "service-exited": "服务意外退出",
  };
  return map[code] ?? code;
}

function renderDetail(el: HTMLElement, detail?: string) {
  if (detail) {
    el.textContent = detail;
    el.classList.remove("hidden");
  } else {
    el.textContent = "";
    el.classList.add("hidden");
  }
}

function renderStopped(message?: string, detail?: string, logPath?: string) {
  $("stopped-message").textContent = message ?? "dsh 服务意外退出。";
  renderDetail($("stopped-detail"), detail);
  $("stopped-detail-label").classList.toggle("hidden", !detail);
  const logEl = $("stopped-log");
  if (logPath) {
    logEl.textContent = `日志：${logPath}`;
    logEl.classList.remove("hidden");
  } else {
    logEl.textContent = "";
    logEl.classList.add("hidden");
  }
  $("btn-open-log").classList.toggle("hidden", !logPath);
  show(views.stopped);
}

function render(status: ShellStatus) {
  switch (status.phase) {
    case "loading":
      ($("loading-text") as HTMLElement).textContent =
        status.message ?? "正在启动 dsh 服务…";
      show(views.loading);
      break;
    case "error": {
      const code = status.code ?? "startup-failed";
      ($("error-message") as HTMLElement).textContent =
        status.message ?? "未知错误，请重试。";
      ($("error-code") as HTMLElement).textContent = friendlyCode(code);
      renderDetail($("error-detail"), status.detail);
      $("btn-retry").classList.toggle("hidden", code === "port-occupied");
      show(views.error);
      break;
    }
    case "setup":
      show(views.setup);
      break;
    case "stopped":
      renderStopped(status.message, status.detail, status.log_path);
      break;
  }
}

async function refreshLanRow() {
  const row = $("lan-access-row");
  try {
    const url = await invoke<string | null>("get_lan_url");
    if (url) {
      ($("lan-url") as HTMLElement).textContent = url;
      row.classList.remove("hidden");
    } else {
      row.classList.add("hidden");
    }
  } catch {
    row.classList.add("hidden");
  }
}

function renderFromHash() {
  const h = location.hash;
  if (h === "#close-dialog") {
    show(views.close);
    void refreshLanRow();
  } else if (h === "#stopped") {
    show(views.stopped);
    invoke<StoppedInfo | null>("get_stopped_info")
      .then((info) => {
        if (info && location.hash === "#stopped") {
          renderStopped(info.message, info.detail, info.log_path);
        }
      })
      .catch(() => {});
  } else if (h === "#restarting") {
    ($("loading-text") as HTMLElement).textContent = "正在重启 dsh 服务…";
    show(views.loading);
  } else if (h === "#upgrading") {
    ($("loading-text") as HTMLElement).textContent =
      "正在升级 dsh，完成后将重启服务…";
    show(views.loading);
  } else if (h.startsWith("#error")) {
    const q = new URLSearchParams(h.slice(h.indexOf("?") + 1));
    render({
      phase: "error",
      code: q.get("code") ?? undefined,
      message: q.get("message") ?? undefined,
      detail: q.get("detail") ?? undefined,
    });
  } else {
    show(views.loading);
  }
}

window.addEventListener("DOMContentLoaded", () => {
  renderFromHash();
  window.addEventListener("hashchange", renderFromHash);

  listen<ShellStatus>("shell://status", (e) => {
    if (location.hash) history.replaceState(null, "", location.pathname);
    render(e.payload);
  });

  $("btn-retry").addEventListener("click", () => invoke("retry_startup"));
  $("btn-exit").addEventListener("click", () => invoke("exit_app"));
  $("btn-restart").addEventListener("click", () => invoke("retry_startup"));
  $("btn-stop-exit").addEventListener("click", () => invoke("exit_app"));
  $("btn-open-log").addEventListener("click", () => invoke("open_service_log"));
  $("btn-recheck").addEventListener("click", () => invoke("retry_startup"));
  $("btn-setup-exit").addEventListener("click", () => invoke("exit_app"));
  $("btn-install").addEventListener("click", () => invoke("install_dsh"));

  $("btn-close-exit").addEventListener("click", () =>
    invoke("choose_close", {
      action: "exit",
      remember: ($("remember-choice") as HTMLInputElement).checked,
    }),
  );
  $("btn-close-dismiss").addEventListener("click", () => invoke("dismiss_close"));
  $("btn-close-restart").addEventListener("click", () => invoke("retry_startup"));
  $("btn-copy-lan").addEventListener("click", async () => {
    const btn = $("btn-copy-lan");
    const ok = await invoke<boolean>("copy_lan_url").catch(() => false);
    const original = btn.dataset.label ?? btn.textContent ?? "复制地址";
    btn.dataset.label = original;
    btn.textContent = ok ? "已复制" : "复制失败";
    window.setTimeout(() => {
      btn.textContent = original;
    }, 1500);
  });
  $("btn-close-tray").addEventListener("click", () =>
    invoke("choose_close", {
      action: "tray",
      remember: ($("remember-choice") as HTMLInputElement).checked,
    }),
  );
});
