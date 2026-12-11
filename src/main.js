const { invoke } = window.__TAURI__.core;
const $ = (id) => document.getElementById(id);

const MODE_LABEL = { "1p": "Subscription", "3p": "Gateway" };
let busy = false;
let last = null;

function log(msg) {
  const t = new Date().toLocaleTimeString();
  $("log").textContent = `[${t}] ${msg}\n` + $("log").textContent;
}

function describe(r) {
  const parts = [
    `+${r.added_to_gateway} ke gateway`,
    `+${r.added_to_subscription} ke subscription`,
    `${r.updated_in_gateway} diperbarui di gateway`,
    `${r.updated_in_subscription} diperbarui di subscription`,
  ];
  if (r.skipped_other_account) parts.push(`${r.skipped_other_account} milik akun lain dilewati`);
  let s = parts.join(", ");
  if (r.errors.length) s += `\nGagal (${r.errors.length}):\n  ` + r.errors.join("\n  ");
  return s;
}

async function refresh() {
  const s = await invoke("status");
  // The app runs in gateway mode only when "3p" is persisted AND a config is applied.
  const effective = s.mode === "3p" && s.gateway_configured ? "3p" : "1p";
  $("mode").textContent = MODE_LABEL[effective];
  $("running").textContent = s.claude_running ? "Berjalan" : "Tertutup";
  $("gwcfg").textContent = s.gateway_configured ? "Ada" : "Belum ada";
  for (const [k, side] of [["sub", s.subscription], ["gw", s.gateway]]) {
    $(`${k}-count`).textContent = side.error ? "—" : `${side.sessions} sesi`;
    $(`${k}-path`).textContent = side.error ?? side.path;
    $(`${k}-path`).classList.toggle("error", !!side.error);
  }
  last = s;
  const storesOk = !s.subscription.error && !s.gateway.error;
  $("to-1p").disabled = busy || effective === "1p" || !storesOk;
  $("to-3p").disabled = busy || effective === "3p" || !storesOk || !s.gateway_configured;
  $("sync").disabled = busy || !storesOk || s.claude_running;
  $("sync").title = s.claude_running ? "Tutup Claude dulu" : "";
  $("preview").disabled = busy || !storesOk;

  const why = [];
  if (!storesOk) why.push("Folder sesi belum ditemukan (lihat kotak di atas).");
  if (!s.gateway_configured)
    why.push("Gateway belum dikonfigurasi. Klik ikon gear di kanan atas untuk mengisi URL dan API key.");
  if (s.claude_running) why.push("Sync manual hanya bisa saat Claude tertutup. Tombol pindah mode menutup Claude sendiri.");
  $("why").textContent = why.join("\n");
  $("why").hidden = !why.length;
  return s;
}

function showLoading(title) {
  $("loading-title").textContent = title;
  $("loading-step").textContent = "Memulai…";
  $("loading").hidden = false;
}

window.__TAURI__.event.listen("progress", (e) => {
  $("loading-step").textContent = e.payload;
});

async function run(label, fn, { loading = false } = {}) {
  busy = true;
  if (loading) showLoading(`${label}…`);
  await refresh();
  log(`${label}…`);
  try {
    log(`${label} selesai: ${await fn()}`);
  } catch (e) {
    log(`${label} gagal: ${e}`);
  } finally {
    busy = false;
    $("loading").hidden = true;
    await refresh();
  }
}

function openSettings() {
  $("gw-url").value = last?.gateway_url ?? "";
  $("gw-key").value = "";
  $("gw-key").placeholder = last?.gateway_has_key ? "Tersimpan. Kosongkan jika tidak diubah" : "sk-...";
  $("gw-key").required = !last?.gateway_has_key;
  $("gw-error").hidden = true;
  $("dev-mode").checked = !!last?.dev_mode;
  $("gw-dialog").showModal();
}
$("settings").addEventListener("click", openSettings);
$("dev-mode").addEventListener("change", async (e) => {
  const enabled = e.target.checked;
  try {
    await invoke("set_dev_mode", { enabled });
    log(`Developer mode ${enabled ? "dinyalakan" : "dimatikan"}. Berlaku setelah Claude dibuka ulang.`);
    await refresh();
  } catch (err) {
    e.target.checked = !enabled;
    $("gw-error").textContent = String(err);
    $("gw-error").hidden = false;
  }
});
$("gw-cancel").addEventListener("click", () => $("gw-dialog").close());
$("gw-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  $("gw-save").disabled = true;
  try {
    await invoke("set_gateway", { url: $("gw-url").value, apiKey: $("gw-key").value });
    $("gw-dialog").close();
    log("Konfigurasi gateway tersimpan");
    await refresh();
  } catch (err) {
    $("gw-error").textContent = String(err);
    $("gw-error").hidden = false;
  } finally {
    $("gw-save").disabled = false;
  }
});
$("refresh").addEventListener("click", () => refresh().catch((e) => log(String(e))));
$("preview").addEventListener("click", () =>
  run("Pratinjau sync", async () => describe(await invoke("sync_now", { dryRun: true }))));
$("sync").addEventListener("click", () =>
  run("Sync", async () => describe(await invoke("sync_now", { dryRun: false })), { loading: true }));
for (const [btn, target] of [["to-1p", "1p"], ["to-3p", "3p"]]) {
  $(btn).addEventListener("click", () =>
    run(`Pindah ke ${MODE_LABEL[target]}`, async () => describe(await invoke("switch_mode", { target })), { loading: true }));
}

async function checkUpdate() {
  try {
    const u = await invoke("check_update");
    if (!u) return;
    $("update-text").textContent = `Versi baru v${u.version} tersedia (sekarang v${u.current}).`;
    $("update").hidden = false;
  } catch (e) {
    log(`Cek update gagal: ${e}`);
  }
}
$("update-btn").addEventListener("click", () =>
  run("Update aplikasi", async () => (await invoke("install_update"), "selesai"), { loading: true }));

refresh().catch((e) => log(String(e)));
checkUpdate();
setInterval(() => !busy && refresh().catch(() => {}), 5000);
