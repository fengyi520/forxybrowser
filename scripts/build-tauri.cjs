// Tauri 出包驱动（CommonJS）
//
// 为什么不直接用 `npm run tauri build`：
//  - tauri CLI 执行 beforeBuildCommand 时用自己的 shell 环境，PATH 会丢，
//    子进程报「'npm' 不是内部或外部命令」（实测）。
//  - ~/.cargo/bin 下是 0 字节的 rustup shim，PATH 没配时 tauri 报
//    `cargo metadata ... program not found`。
// 所以拆开：先自己把前端构建好（直接调 node 入口，不经 npm 的 shell），
// 再让 tauri build 用 --config 把 beforeBuildCommand 置空。
//
// 三条踩过的硬约束：
//  1. 必须是 .cjs —— 根 package.json 有 "type": "module"，.js 会被当 ESM，
//     顶层 return / require 都不合法，会静默语法错（日志一片空白）。
//  2. 日志必须 fs.appendFileSync —— createWriteStream 是异步的，进程被清理时
//     缓冲区直接丢，表现为「日志被清空后一无所知」。
//  3. 必须同步 spawnSync，且调用方要在**同一次** shell 调用内轮询本脚本写的
//     .done 文件；异步 spawn 的子进程会随工具调用结束被一起清理。
//
// 用法：node scripts/build-tauri.cjs [--skip-frontend]
const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");

const ROOT = path.resolve(__dirname, "..");
const LOG = path.join(ROOT, "_build.log");
const DONE = path.join(ROOT, "_build.done");
const skipFrontend = process.argv.includes("--skip-frontend");

const log = (s) => {
  try {
    fs.appendFileSync(LOG, (typeof s === "string" ? s : String(s)) + "\n", "utf8");
  } catch (_) {
    /* 日志写不进去也不能让构建崩 */
  }
};

fs.writeFileSync(LOG, "", "utf8");
fs.rmSync(DONE, { force: true });

try {
  const MSVC = "C:\\Program Files (x86)\\Microsoft Visual Studio\\2019\\BuildTools\\VC\\Tools\\MSVC\\14.29.30133";
  const WINSDK = "C:\\Program Files (x86)\\Windows Kits\\10";
  const SDK = "10.0.19041.0";
  const RUST_BIN = path.join(process.env.USERPROFILE, ".rustup", "toolchains", "stable-x86_64-pc-windows-msvc", "bin");
  const CARGO_HOME_BIN = path.join(process.env.USERPROFILE, ".cargo", "bin");

  if (!fs.existsSync(MSVC)) {
    log(`FATAL MSVC 不存在: ${MSVC}`);
    fs.writeFileSync(DONE, "no-msvc");
    process.exit(1);
  }

  // Win32 环境块大小写不敏感，但 process.env 是普通 JS 对象。真实键名是 `Path`，
  // 再塞一个 `PATH` 会变成两个同义变量，CreateProcess 只认其中一个 —— 症状是
  // PATH 明明加了目录，子进程依然报「不是内部或外部命令」。先删干净再写一份。
  const env = { ...process.env };
  for (const k of Object.keys(env)) {
    const u = k.toUpperCase();
    if (u === "PATH" || u === "INCLUDE" || u === "LIB") delete env[k];
  }
  env.PATH = [
    `${MSVC}\\bin\\Hostx64\\x64`,
    `${WINSDK}\\bin\\${SDK}\\x64`,
    path.dirname(process.execPath),
    path.join(ROOT, "node_modules", ".bin"),
    CARGO_HOME_BIN,
    RUST_BIN,
    process.env.Path || process.env.PATH || "",
  ].join(";");
  env.INCLUDE = `${MSVC}\\include;${WINSDK}\\Include\\${SDK}\\ucrt;${WINSDK}\\Include\\${SDK}\\um;${WINSDK}\\Include\\${SDK}\\shared;${WINSDK}\\Include\\${SDK}\\winrt;${WINSDK}\\Include\\${SDK}\\cppwinrt`;
  env.LIB = `${MSVC}\\lib\\x64;${WINSDK}\\Lib\\${SDK}\\ucrt\\x64;${WINSDK}\\Lib\\${SDK}\\um\\x64`;
  // tauri CLI 靠这些决定按 release 编；缺了会落到 dev（rustc 带 --cfg dev），
  // 出包后 exe 不嵌入 dist，装到用户机上直接 ERR_CONNECTION_REFUSED。
  env.TAURI_ENV_PLATFORM = "windows";
  env.TAURI_ENV_ARCH = "x86_64";

  const NODE = process.execPath;
  const tauriJs = path.join(ROOT, "node_modules", "@tauri-apps", "cli", "tauri.js");
  const tscJs = path.join(ROOT, "node_modules", "typescript", "bin", "tsc");
  const viteJs = path.join(ROOT, "node_modules", "vite", "bin", "vite.js");

  log(`[driver] node=${NODE}`);
  log(`[driver] tools tsc=${fs.existsSync(tscJs)} vite=${fs.existsSync(viteJs)} tauri=${fs.existsSync(tauriJs)}`);

  if (!skipFrontend) {
    // tsc 与 vite 都直接调 node 入口：绕开 npm 的 shell 层（见文件头）。
    log("[1/3] tsc");
    const tsc = spawnSync(NODE, [tscJs], { cwd: ROOT, env, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });
    log(`tsc exit=${tsc.status} err=${tsc.error ? tsc.error.message : ""}`);
    if (tsc.stdout) log(tsc.stdout);
    if (tsc.stderr) log(tsc.stderr);
    if (tsc.status !== 0) {
      log("[driver] 类型检查失败，中止");
      fs.writeFileSync(DONE, "tsc-failed");
      process.exit(1);
    }

    log("[2/3] vite build");
    const vite = spawnSync(NODE, [viteJs, "build"], { cwd: ROOT, env, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });
    log(`vite exit=${vite.status} err=${vite.error ? vite.error.message : ""}`);
    if (vite.stdout) log(vite.stdout);
    if (vite.stderr) log(vite.stderr);
    if (vite.status !== 0) {
      log("[driver] 前端构建失败，中止");
      fs.writeFileSync(DONE, "vite-failed");
      process.exit(1);
    }
  } else {
    log("[1/3][2/3] --skip-frontend：沿用现有 dist");
  }

  log("[3/3] tauri build 开始 " + new Date().toISOString());
  const cfgOverride = JSON.stringify({ build: { beforeBuildCommand: "" } });
  const r = spawnSync(NODE, [tauriJs, "build", "--config", cfgOverride], {
    cwd: ROOT,
    env,
    encoding: "utf8",
    maxBuffer: 512 * 1024 * 1024,
  });
  log(`[3/3] tauri exit=${r.status} signal=${r.signal} err=${r.error ? r.error.message : ""}`);
  if (r.stdout) log(r.stdout);
  if (r.stderr) log(r.stderr);
  fs.writeFileSync(DONE, r.status == null ? "killed" : String(r.status));
} catch (e) {
  log("FATAL " + (e && e.stack ? e.stack : String(e)));
  try {
    fs.writeFileSync(DONE, "fatal");
  } catch (_) {}
}
