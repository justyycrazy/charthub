# 冻结的测试数据（tests/fixtures/）

`src/data/local_import.rs` 里断言精确数值的用例只读这里的文件，不直接读 `samples/`。
`tests/fixtures/**` 在 `.gitattributes` 中标为 `-text`，字节与行尾原样保留。

## 来源

每个文件都是 `samples/` 中对应文件的字节级摘录：

| fixture | 来源 | 取法 |
|---|---|---|
| `tdx/999999_daily.txt`、`.xls` | `samples/999999/日/999999.*` | 两行文件头 + 前 10 根 |
| `tdx/999999_45m.txt` | `samples/999999/45分/999999.txt` | 同上 |
| `tdx/999999_weekly.txt` | `samples/999999/周/999999.txt` | 同上 |
| `tdx/999999_monthly.txt` | `samples/999999/月/999999.txt` | 同上 |
| `tdx/159915_daily.txt`、`.xls` | `samples/159915/日/159915.*` | 同上 |
| `mt4/EURUSDm5.csv`、`mt4/EURUSDm15.csv` | `samples/EURUSDm/` | 完整文件 |
| `mt4/XAUUSDm1440.csv` | `samples/XAUUSDm/XAUUSDm1440.csv` | 前 10 根 |

重新摘录（路径相对仓库根目录）：

```bash
head -n 12 "samples/999999/日/999999.txt" > tests/fixtures/tdx/999999_daily.txt
head -n 10 samples/XAUUSDm/XAUUSDm1440.csv > tests/fixtures/mt4/XAUUSDm1440.csv
```

## 重新导出 `samples/` 之后

不用动这里：`samples/` 更新不影响这些用例。读 `samples/` 的其余用例只看
能否导入和周期识别，由 `every_live_sample_imports` 等用例覆盖。

## 有意重新基线化时

把 `samples/` 里对应的文件按上表的取法重新复制到这里（字节不变），然后按失败
输出更新 `local_import.rs` 里的期望值。两个 EURUSD 点数图基线（`EURUSDm5.csv`、
`EURUSDm15.csv`）的格值、列数、格数请同时独立核算，不要只抄实现的输出：
格值由末 100 根 K 线的 ATR 按 2% 相对误差取整得到，列数与格数可以用按算法文档
独立重写的状态机逐根比对。
