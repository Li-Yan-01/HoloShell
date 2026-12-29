// Writes THIRD-PARTY.md: what ends up in the app and under which license.
// Run `node scripts/third-party.mjs` after changing dependencies.
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";

const root = new URL("../", import.meta.url);
const read = (path) => JSON.parse(readFileSync(new URL(path, root)));
const byName = (a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version);

// Rust: everything reached from the app through normal dependencies. Build and
// test tools do not end up in the program.
const cargo = JSON.parse(
  execFileSync("cargo", ["metadata", "--format-version", "1", "--locked"], {
    cwd: root,
    maxBuffer: 256 * 1024 * 1024,
  }),
);
const nodes = new Map(cargo.resolve.nodes.map((node) => [node.id, node]));
const reached = new Set();
const pending = [...cargo.workspace_members];
while (pending.length) {
  const id = pending.pop();
  if (reached.has(id)) continue;
  reached.add(id);
  for (const dependency of nodes.get(id).deps) {
    if (dependency.dep_kinds.some((kind) => kind.kind === null)) pending.push(dependency.pkg);
  }
}
const crates = cargo.packages
  .filter((p) => reached.has(p.id) && !cargo.workspace_members.includes(p.id))
  .map((p) => ({ name: p.name, version: p.version, license: p.license ?? `见 ${p.license_file}` }))
  .sort(byName);

// npm: what the interface is built from.
const npm = Object.entries(read("package-lock.json").packages)
  .filter(([path, p]) => path && !p.dev)
  .map(([path, p]) => ({
    name: path.split("node_modules/").pop(),
    version: p.version,
    license: p.license ?? "见包内文件",
  }))
  .sort(byName);

const table = (packages) =>
  ["| 名称 | 版本 | 许可证 |", "| --- | --- | --- |"]
    .concat(packages.map((p) => `| ${p.name} | ${p.version} | ${p.license.replaceAll("|", "\\|")} |`))
    .join("\n");

writeFileSync(
  new URL("THIRD-PARTY.md", root),
  `# 第三方组件与授权

本文件由 \`node scripts/third-party.mjs\` 生成，请勿手工修改。

下面是进入应用程序的第三方组件（不含只在构建和测试时用到的工具；Rust
部分包含所有平台的依赖，因此比某一平台实际用到的多）。各组件版权归其作者所有。

**分发安装包时**：MIT、Apache-2.0、BSD、ISC 等许可证要求随程序附上它们的版权声明和
许可证全文，本清单只列名称和许可证类型，不能代替全文。MPL-2.0 组件按原样使用、
未作修改，源码见 [crates.io](https://crates.io)。

## 数据

地图上的陆地点阵（\`src/land-dots.ts\`）由 [Natural Earth](https://www.naturalearthdata.com)
的海岸线数据生成（公共领域），经 [world-atlas](https://github.com/topojson/world-atlas) 打包。

## 界面（npm，${npm.length} 个）

${table(npm)}

## 核心与外壳（Rust，${crates.length} 个）

${table(crates)}
`,
);
console.log(`THIRD-PARTY.md: ${npm.length} npm, ${crates.length} crates`);
