// 要求每个 PR 必须更新 CHANGELOG.md（标准变更日志）。
// 例外：分支名以 dependabot/ 开头，或 PR 带 "skip-changelog" 标签，或 docs/ci/chore 分支。
// 需要环境变量：BASE_REF（目标分支），HEAD_REF（可选），PR_LABELS（逗号分隔，可选）
import { execFileSync } from "node:child_process";

const base = process.env.BASE_REF || "";
const head = process.env.HEAD_REF || "";
const labels = (process.env.PR_LABELS || "")
  .split(",")
  .map((s) => s.trim())
  .filter(Boolean);

const skip =
  labels.includes("skip-changelog") ||
  /^dependabot\//.test(head) ||
  /^(docs|ci|chore)\//.test(head);

if (skip) {
  console.log("已跳过校验（skip-changelog 标签 / dependabot / docs-ci-chore 分支）");
  process.exit(0);
}

if (!/^[A-Za-z0-9][A-Za-z0-9._/-]*$/.test(base) || base.includes("..")) {
  console.error(`::error::无效的 BASE_REF：${base || "(空)"}`);
  process.exit(1);
}

// Fail closed: if we cannot verify the diff against the base branch, fail the check.
// Do NOT use --depth=1 here: truncating origin/<base> can remove the merge base and
// break the three-dot diff `origin/<base>...HEAD`.
try {
  execFileSync(
    "git",
    ["fetch", "--no-tags", "--force", "origin", `+refs/heads/${base}:refs/remotes/origin/${base}`],
    { stdio: "pipe" }
  );
  const out = execFileSync("git", ["diff", "--name-only", `origin/${base}...HEAD`], {
    encoding: "utf8",
  });
  const changed = out.split(/\r?\n/).filter(Boolean);

  if (!changed.includes("CHANGELOG.md")) {
    console.error(
      '::error file=CHANGELOG.md::本 PR 未更新 CHANGELOG.md。请在 [Unreleased] 下按标准分类补充条目；若确无需（纯文档/CI/依赖），请给 PR 添加 "skip-changelog" 标签。'
    );
    process.exit(1);
  }

  console.log("CHANGELOG.md 已在本次 PR 更新 ✓");
} catch (e) {
  const detail = e?.stderr ? String(e.stderr).trim() : String(e?.message || e);
  console.error("::error::无法确认本 PR 已更新 CHANGELOG.md（基线拉取或差异计算失败，门禁按失败处理）：" + detail);
  process.exit(1);
}
