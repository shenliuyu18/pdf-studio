// 校验 CHANGELOG.md 是否符合 Keep a Changelog 1.1.0 结构。
// 用法：node scripts/check-changelog.mjs
import fs from "node:fs";

const FILE = "CHANGELOG.md";
const ALLOWED = ["Added", "Changed", "Deprecated", "Removed", "Fixed", "Security"];

if (!fs.existsSync(FILE)) {
  console.error("::error file=CHANGELOG.md::未找到 CHANGELOG.md");
  process.exit(1);
}

const text = fs.readFileSync(FILE, "utf8");
const errors = [];

if (!/^#\s*Changelog/m.test(text)) errors.push('缺少标题 "# Changelog"');
if (!/^##\s*\[Unreleased\]/m.test(text)) errors.push('缺少 "## [Unreleased]" 段');

// [Unreleased] 段内容
const parts = text.split(/^##\s*\[Unreleased\]/m);
const unrel = parts.length > 1 ? parts[1].split(/^##\s*\[/m)[0] : "";
if (!/###\s+(Added|Changed|Deprecated|Removed|Fixed|Security)/.test(unrel)) {
  errors.push("[Unreleased] 下需至少一个标准分类（Added / Changed / Deprecated / Removed / Fixed / Security）");
}
if (!/^[-*]\s+\S/m.test(unrel)) {
  errors.push("[Unreleased] 下需至少一条列表条目（以 - 开头）");
}

// 所有 ### 分类标题必须是标准分类
const cats = [...text.matchAll(/^###\s+(.+)$/gm)].map((m) => m[1].replace(/[:：]\s*$/, "").trim());
const bad = cats.filter((c) => !ALLOWED.some((a) => c.toLowerCase().startsWith(a.toLowerCase())));
if (bad.length) errors.push("存在非标准分类：" + [...new Set(bad)].join(", "));

if (errors.length) {
  for (const e of errors) console.error("::error file=CHANGELOG.md::" + e);
  process.exit(1);
}
console.log("CHANGELOG 格式校验通过 ✓");
