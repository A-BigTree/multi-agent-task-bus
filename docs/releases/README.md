# 发版说明

## 发版流程

1. 从 master 开一个只带版本说明的分支：

   ```console
   git checkout master && git pull
   git checkout -b release/v0.2.0
   ```

2. 新建 `docs/releases/v0.2.0.md`（第一行必须是 `# v0.2.0`），写清这一版的变化。
3. 开 PR 合入 master；合并后 `.github/workflows/release.yml` 会自动校验版本说明、构建三平台发布包，并在合并提交上创建 tag `v0.2.0` 和 GitHub Release。
4. **不要手工推 tag**。版本号取自分支名，说明文件缺失或第一行对不上时工作流会直接失败。

多个 feature 可以先分别合入 master，发版时再用一个 `release/vX.Y.Z` PR 统一写版本说明和定版本号。

## 版本说明模板

```markdown
# v0.2.0

## 新增

- 一两句话说明新增了什么、怎么用。

## 修复

- 修了什么、之前的表现。

## 升级注意

- 需要改配置、重建账本之类的地方；没有就删掉这一节。
```

安装说明由 `.github/release-footer.md` 自动接在版本说明后面，不用写进版本说明里。
