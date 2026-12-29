// 要求每个 PR 必须更新 CHANGELOG.md（标准变更日志）。
// 例外：分支名以 dependabot/ 开头，或 PR 带 "skip-changelog" 标签，或 docs/ci/chore 分支。
// 需要环境变量：BASE_REF（目标分支），HEAD_REF（可选），PR_LABELS（逗号分隔，可选）
import { execSync } from "node:child_process";

const base = process.env.BASE_REF;
const head = process.env.HEAD_REF || "";
const labels = (process.env.PR_LABELS || "")
  .split(",")
  .map((s) => s.trim())
  .filter(Boolean);

const skip =
  labels.includes("skip-changelog") ||
  /^dependabot\//.test(head) ||
  /^(docs|ci|chore)\//.test(head);

let changed = [];
try {
  execSync(`git fetch origin ${base} --depth=1`, { stdio: "ignore" });
  const out = execSync(`git diff --name-only origin/${base}...HEAD`, { encoding: "utf8" });
  changed = out.split(/\r?\n/).filter(Boolean);
} catch (e) {
  console.error("::warning::无法计算与基线的差异，跳过 CHANGELOG 变更校验");
  process.exit(0);
}

if (skip) {
  console.log("已跳过校验（skip-changelog 标签 / dependabot / docs-ci-chore 分支）");
  process.exit(0);
}

if (!changed.includes("CHANGELOG.md")) {
  console.error(
    '::error file=CHANGELOG.md::本 PR 未更新 CHANGELOG.md。请在 [Unreleased] 下按标准分类补充条目；若确无需（纯文档/CI/依赖），请给 PR 添加 "skip-changelog" 标签。'
  );
  process.exit(1);
}

console.log("CHANGELOG.md 已在本次 PR 更新 ✓");
