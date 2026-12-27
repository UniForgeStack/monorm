# Results of `vali`

Each number is measured: the best time of one call. Darwin arm64, load at the start: 1.85 2.44 3.73.

## Python

| Case | Items | Operation | vali µs | Pydantic µs | msgspec µs | vali / Pydantic | vali / msgspec | Fast path |
|---|---:|---|---:|---:|---:|---:|---:|---|
| users | 1 | `parse_json` | 1.01 | 2.36 | 1.16 | 0.43 | 0.87 | yes |
| users | 1 | `parse` | 0.71 | 1.76 | 1.22 | 0.40 | 0.58 | yes |
| users | 1 | `dump_json` | 0.50 | 1.61 | 0.34 | 0.31 | 1.49 | yes |
| users | 1 | `dump` | 0.55 | 1.37 | 0.53 | 0.40 | 1.04 | yes |
| users | 1,000 | `parse_json` | 840.25 | 2283.79 | 1211.54 | 0.37 | 0.69 | yes |
| 8 threads | 1,000 | `parse_json` | 9388.96 | 29200.46 | 13881.58 | 0.32 | 0.68 | yes |
| users | 1,000 | `parse` | 511.00 | 1736.25 | 920.87 | 0.29 | 0.55 | yes |
| 8 threads | 1,000 | `parse` | 5438.54 | 17081.42 | 10107.83 | 0.32 | 0.54 | yes |
| users | 1,000 | `dump_json` | 339.00 | 851.00 | 231.48 | 0.40 | 1.46 | yes |
| 8 threads | 1,000 | `dump_json` | 3101.75 | 7586.83 | 2063.29 | 0.41 | 1.50 | yes |
| users | 1,000 | `dump` | 446.48 | 877.33 | 376.81 | 0.51 | 1.18 | yes |
| 8 threads | 1,000 | `dump` | 4015.50 | 8044.33 | 3733.54 | 0.50 | 1.08 | yes |
| dates | 1 | `parse_json` | 0.85 | 1.43 | 0.55 | 0.59 | 1.56 | yes |
| dates | 1 | `parse` | 0.47 | 0.87 | 0.49 | 0.54 | 0.96 | yes |
| dates | 1 | `dump_json` | 0.65 | 1.75 | 0.31 | 0.37 | 2.08 | yes |
| dates | 1 | `dump` | 0.37 | 0.85 | 0.33 | 0.43 | 1.12 | yes |
| dates | 1,000 | `parse_json` | 608.96 | 1018.33 | 537.79 | 0.60 | 1.13 | yes |
| dates | 1,000 | `parse` | 245.25 | 513.42 | 130.51 | 0.48 | 1.88 | yes |
| dates | 1,000 | `dump_json` | 451.92 | 959.62 | 206.35 | 0.47 | 2.19 | yes |
| dates | 1,000 | `dump` | 249.44 | 318.37 | 130.36 | 0.78 | 1.91 | yes |
| union | 1 | `parse_json` | 0.50 | 1.46 | 0.30 | 0.34 | 1.70 | yes |
| union | 1 | `parse` | 0.54 | 1.53 | 0.74 | 0.36 | 0.74 | yes |
| union | 1 | `dump_json` | 0.46 | 2.29 | 0.23 | 0.20 | 2.04 | yes |
| union | 1 | `dump` | 0.29 | 1.10 | 0.34 | 0.26 | 0.86 | yes |
| union | 1,000 | `parse_json` | 285.29 | 1124.92 | 235.71 | 0.25 | 1.21 | yes |
| union | 1,000 | `parse` | 206.37 | 906.46 | 189.15 | 0.23 | 1.09 | yes |
| union | 1,000 | `dump_json` | 102.82 | 728.92 | 67.69 | 0.14 | 1.52 | yes |
| union | 1,000 | `dump` | 193.13 | 606.62 | 172.52 | 0.32 | 1.12 | yes |
| defaults | 1 | `parse_json` | 0.34 | 0.91 | 0.17 | 0.37 | 2.04 | yes |
| defaults | 1 | `parse` | 0.30 | 0.79 | 0.46 | 0.38 | 0.66 | yes |
| defaults | 1 | `dump_json` | 0.33 | 1.13 | 0.22 | 0.29 | 1.49 | yes |
| defaults | 1 | `dump` | 0.28 | 0.88 | 0.33 | 0.31 | 0.84 | yes |
| defaults | 1,000 | `parse_json` | 123.68 | 514.13 | 118.89 | 0.24 | 1.04 | yes |
| defaults | 1,000 | `parse` | 92.32 | 428.33 | 88.37 | 0.22 | 1.04 | yes |
| defaults | 1,000 | `dump_json` | 156.28 | 424.71 | 138.97 | 0.37 | 1.12 | yes |
| defaults | 1,000 | `dump` | 176.71 | 390.04 | 145.67 | 0.45 | 1.21 | yes |
| unknown key | 1 | `parse_json` | 1.83 | 2.87 | 1.43 | 0.64 | 1.28 | yes |
| unknown key | 1 | `parse` | 0.90 | 1.75 | 1.25 | 0.51 | 0.72 | yes |
| unknown key | 1 | `dump_json` | 0.51 | 1.58 | 0.34 | 0.32 | 1.49 | yes |
| unknown key | 1 | `dump` | 0.55 | 1.38 | 0.52 | 0.40 | 1.06 | yes |
| unknown key | 1,000 | `parse_json` | 1971.58 | 3540.12 | 2015.04 | 0.56 | 0.98 | yes |
| unknown key | 1,000 | `parse` | 662.75 | 1570.63 | 880.75 | 0.42 | 0.75 | yes |
| unknown key | 1,000 | `dump_json` | 341.92 | 862.71 | 231.79 | 0.40 | 1.48 | yes |
| unknown key | 1,000 | `dump` | 455.58 | 905.58 | 376.42 | 0.50 | 1.21 | yes |
| long texts | 1 | `parse_json` | 3.60 | 4.36 | 3.58 | 0.83 | 1.01 | yes |
| long texts | 1 | `parse` | 0.31 | 0.73 | 0.45 | 0.43 | 0.69 | yes |
| long texts | 1 | `dump_json` | 1.55 | 3.44 | 1.23 | 0.45 | 1.26 | yes |
| long texts | 1 | `dump` | 0.22 | 0.76 | 0.28 | 0.29 | 0.78 | yes |
| long texts | 1,000 | `parse_json` | 3756.25 | 4850.04 | 3501.50 | 0.77 | 1.07 | yes |
| long texts | 1,000 | `parse` | 98.57 | 380.04 | 88.99 | 0.26 | 1.11 | yes |
| long texts | 1,000 | `dump_json` | 1697.21 | 2329.21 | 1542.12 | 0.73 | 1.10 | yes |
| long texts | 1,000 | `dump` | 112.32 | 248.00 | 96.81 | 0.45 | 1.16 | yes |
| type check | 1 | `parse_json` | 0.46 | 0.97 | 0.19 | 0.48 | 2.40 | yes |
| type check | 1 | `parse` | 0.44 | 0.86 | 0.51 | 0.52 | 0.88 | yes |
| type check | 1 | `dump_json` | 0.30 | 1.17 | 0.15 | 0.26 | 2.02 | yes |
| type check | 1 | `dump` | 0.21 | 0.75 | 0.28 | 0.29 | 0.75 | yes |
| type check | 1,000 | `parse_json` | 218.75 | 608.21 | 168.54 | 0.36 | 1.30 | yes |
| type check | 1,000 | `parse` | 191.77 | 580.17 | 149.63 | 0.33 | 1.28 | yes |
| type check | 1,000 | `dump_json` | 67.17 | 271.36 | 43.14 | 0.25 | 1.56 | yes |
| type check | 1,000 | `dump` | 96.83 | 223.79 | 87.54 | 0.43 | 1.11 | yes |
| now | 1 | `parse_json` | 0.43 | 1.20 | 0.43 | 0.36 | 0.99 | yes |
| now | 1 | `parse` | 0.39 | 1.02 | 0.73 | 0.38 | 0.53 | yes |
| now | 1 | `dump_json` | 0.55 | 1.78 | 0.17 | 0.31 | 3.27 | yes |
| now | 1 | `dump` | 0.23 | 0.77 | 0.29 | 0.30 | 0.79 | yes |
| now | 1,000 | `parse_json` | 113.93 | 740.21 | 380.04 | 0.15 | 0.30 | yes |
| now | 1,000 | `parse` | 89.52 | 698.25 | 360.29 | 0.13 | 0.25 | yes |
| now | 1,000 | `dump_json` | 203.25 | 591.37 | 48.87 | 0.34 | 4.16 | yes |
| now | 1,000 | `dump` | 105.37 | 226.02 | 89.80 | 0.47 | 1.17 | yes |
| map | 1 | `parse_json` | 0.79 | 1.26 | 0.37 | 0.62 | 2.15 | yes |
| map | 1 | `parse` | 0.47 | 0.96 | 0.58 | 0.49 | 0.81 | yes |
| map | 1 | `dump_json` | 0.46 | 1.19 | 0.25 | 0.39 | 1.84 | yes |
| map | 1 | `dump` | 0.38 | 0.97 | 0.41 | 0.39 | 0.92 | yes |
| map | 1,000 | `parse_json` | 752.46 | 982.00 | 480.00 | 0.77 | 1.57 | yes |
| map | 1,000 | `parse` | 296.79 | 651.21 | 249.75 | 0.46 | 1.19 | yes |
| map | 1,000 | `dump_json` | 271.52 | 484.71 | 132.19 | 0.56 | 2.05 | yes |
| map | 1,000 | `dump` | 303.92 | 477.04 | 279.12 | 0.64 | 1.09 | yes |
| extra keys | 1 | `parse_json` | 0.88 | 1.29 |  | 0.68 |  | yes |
| extra keys | 1 | `parse` | 0.54 | 0.96 |  | 0.56 |  | yes |
| extra keys | 1 | `dump_json` | 0.48 | 1.17 |  | 0.41 |  | yes |
| extra keys | 1 | `dump` | 0.45 | 1.03 |  | 0.44 |  | yes |
| extra keys | 1,000 | `parse_json` | 763.08 | 980.25 |  | 0.78 |  | yes |
| extra keys | 1,000 | `parse` | 324.08 | 628.25 |  | 0.52 |  | yes |
| extra keys | 1,000 | `dump_json` | 285.48 | 413.00 |  | 0.69 |  | yes |
| extra keys | 1,000 | `dump` | 319.35 | 515.73 |  | 0.62 |  | yes |
| hook | 1 | `parse_json` | 0.87 | 0.99 | 0.24 | 0.88 | 3.71 | yes |
| hook | 1 | `parse` | 0.77 | 0.82 | 0.50 | 0.94 | 1.56 | yes |
| hook | 1 | `dump_json` | 0.24 | 0.90 | 0.10 | 0.27 | 2.47 | yes |
| hook | 1 | `dump` | 0.22 | 0.76 | 0.29 | 0.30 | 0.78 | yes |
| hook | 1,000 | `parse_json` | 403.58 | 625.54 | 196.53 | 0.65 | 2.05 | yes |
| hook | 1,000 | `parse` | 330.33 | 469.46 | 139.64 | 0.70 | 2.37 | yes |
| hook | 1,000 | `dump_json` | 66.33 | 215.79 | 40.46 | 0.31 | 1.64 | yes |
| hook | 1,000 | `dump` | 103.42 | 231.86 | 90.70 | 0.45 | 1.14 | yes |
| one issue | 1 | `parse_json` | 6.60 | 3.08 | 0.72 | 2.14 | 9.14 | no |
| one issue | 1 | `parse` | 6.45 | 2.26 | 1.67 | 2.85 | 3.87 | no |
| one issue | 1,000 | `parse_json` | 4626.67 | 3008.33 | 1443.75 | 1.54 | 3.20 | no |
| one issue | 1,000 | `parse` | 4276.33 | 1751.13 | 895.17 | 2.44 | 4.78 | no |

## node

| Case | Items | Operation | vali µs | Zod µs | vali / Zod |
|---|---:|---|---:|---:|---:|
| users | 1 | `parseJson` | 8.71 | 1.87 | 4.65 |
| users | 1 | `parse` | 11.40 | 0.95 | 11.96 |
| users | 1 | `dumpJson` | 7.78 | 0.75 | 10.33 |
| users | 1 | `dump` | 11.03 | 0.40 | 27.33 |
| users | 1,000 | `parseJson` | 8283.00 | 2882.96 | 2.87 |
| users | 1,000 | `parse` | 25784.50 | 2938.96 | 8.77 |
| users | 1,000 | `dumpJson` | 9649.83 | 929.33 | 10.38 |
| users | 1,000 | `dump` | 14607.75 | 1218.42 | 11.99 |
| union | 1 | `parseJson` | 4.84 | 0.98 | 4.92 |
| union | 1 | `parse` | 5.09 | 0.30 | 17.16 |
| union | 1 | `dumpJson` | 5.96 | 0.39 | 15.24 |
| union | 1 | `dump` | 4.78 | 0.15 | 31.76 |
| union | 1,000 | `parseJson` | 2459.96 | 728.83 | 3.38 |
| union | 1,000 | `parse` | 8770.13 | 792.12 | 11.07 |
| union | 1,000 | `dumpJson` | 3020.04 | 296.83 | 10.17 |
| union | 1,000 | `dump` | 4184.75 | 256.50 | 16.31 |
| defaults | 1 | `parseJson` | 8.54 | 0.66 | 12.90 |
| defaults | 1 | `parse` | 7.38 | 0.45 | 16.36 |
| defaults | 1 | `dumpJson` | 4.61 | 0.43 | 10.63 |
| defaults | 1 | `dump` | 16.30 | 0.80 | 20.34 |
| defaults | 1,000 | `parseJson` | 1715.58 | 250.75 | 6.84 |
| defaults | 1,000 | `parse` | 2579.96 | 179.03 | 14.41 |
| defaults | 1,000 | `dumpJson` | 2939.29 | 366.54 | 8.02 |
| defaults | 1,000 | `dump` | 3880.04 | 295.75 | 13.12 |
| unknown key | 1 | `parseJson` | 9.47 | 2.17 | 4.37 |
| unknown key | 1 | `parse` | 13.48 | 0.96 | 14.05 |
| unknown key | 1 | `dumpJson` | 7.81 | 0.76 | 10.28 |
| unknown key | 1 | `dump` | 11.08 | 0.41 | 27.10 |
| unknown key | 1,000 | `parseJson` | 8168.17 | 2159.79 | 3.78 |
| unknown key | 1,000 | `parse` | 11696.79 | 1071.96 | 10.91 |
| unknown key | 1,000 | `dumpJson` | 7474.13 | 894.71 | 8.35 |
| unknown key | 1,000 | `dump` | 10732.17 | 481.17 | 22.30 |
| long texts | 1 | `parseJson` | 9.57 | 2.64 | 3.63 |
| long texts | 1 | `parse` | 13.06 | 0.10 | 135.76 |
| long texts | 1 | `dumpJson` | 12.12 | 2.16 | 5.61 |
| long texts | 1 | `dump` | 8.15 | 0.06 | 127.08 |
| long texts | 1,000 | `parseJson` | 12595.63 | 3706.00 | 3.40 |
| long texts | 1,000 | `parse` | 8396.79 | 51.99 | 161.50 |
| long texts | 1,000 | `dumpJson` | 9527.87 | 1957.46 | 4.87 |
| long texts | 1,000 | `dump` | 8366.17 | 50.36 | 166.14 |
| type check | 1 | `parseJson` | 2.41 | 0.52 | 4.62 |
| type check | 1 | `parse` | 3.11 | 0.31 | 9.98 |
| type check | 1 | `dumpJson` | 2.42 | 0.36 | 6.66 |
| type check | 1 | `dump` | 2.99 | 0.30 | 9.98 |
| type check | 1,000 | `parseJson` | 1116.37 | 405.46 | 2.75 |
| type check | 1,000 | `parse` | 1740.50 | 294.13 | 5.92 |
| type check | 1,000 | `dumpJson` | 1317.67 | 326.00 | 4.04 |
| type check | 1,000 | `dump` | 1746.96 | 284.10 | 6.15 |

## bun

| Case | Items | Operation | vali µs | Zod µs | vali / Zod |
|---|---:|---|---:|---:|---:|
| users | 1 | `parseJson` | 6.98 | 1.01 | 6.91 |
| users | 1 | `parse` | 10.25 | 0.54 | 19.01 |
| users | 1 | `dumpJson` | 7.36 | 0.62 | 11.85 |
| users | 1 | `dump` | 9.49 | 0.35 | 26.91 |
| users | 1,000 | `parseJson` | 5881.29 | 1344.29 | 4.38 |
| users | 1,000 | `parse` | 7426.38 | 597.42 | 12.43 |
| users | 1,000 | `dumpJson` | 5694.83 | 650.63 | 8.75 |
| users | 1,000 | `dump` | 7608.67 | 375.92 | 20.24 |
| union | 1 | `parseJson` | 2.92 | 0.38 | 7.79 |
| union | 1 | `parse` | 4.57 | 0.24 | 19.38 |
| union | 1 | `dumpJson` | 3.02 | 0.26 | 11.68 |
| union | 1 | `dump` | 4.16 | 0.14 | 29.57 |
| union | 1,000 | `parseJson` | 1875.58 | 452.29 | 4.15 |
| union | 1,000 | `parse` | 2785.37 | 224.08 | 12.43 |
| union | 1,000 | `dumpJson` | 2214.83 | 250.77 | 8.83 |
| union | 1,000 | `dump` | 2659.29 | 169.89 | 15.65 |
| defaults | 1 | `parseJson` | 2.65 | 0.19 | 14.10 |
| defaults | 1 | `parse` | 2.95 | 0.13 | 22.25 |
| defaults | 1 | `dumpJson` | 4.17 | 0.36 | 11.54 |
| defaults | 1 | `dump` | 4.90 | 0.20 | 23.89 |
| defaults | 1,000 | `parseJson` | 1254.12 | 218.69 | 5.73 |
| defaults | 1,000 | `parse` | 1776.42 | 134.06 | 13.25 |
| defaults | 1,000 | `dumpJson` | 2795.75 | 355.40 | 7.87 |
| defaults | 1,000 | `dump` | 2929.46 | 197.81 | 14.81 |
| unknown key | 1 | `parseJson` | 8.86 | 1.16 | 7.61 |
| unknown key | 1 | `parse` | 15.74 | 0.75 | 20.95 |
| unknown key | 1 | `dumpJson` | 10.05 | 0.86 | 11.67 |
| unknown key | 1 | `dump` | 9.59 | 0.35 | 27.72 |
| unknown key | 1,000 | `parseJson` | 8640.71 | 1736.92 | 4.97 |
| unknown key | 1,000 | `parse` | 9032.08 | 613.92 | 14.71 |
| unknown key | 1,000 | `dumpJson` | 6092.04 | 643.17 | 9.47 |
| unknown key | 1,000 | `dump` | 7797.88 | 462.75 | 16.85 |
| long texts | 1 | `parseJson` | 8.14 | 2.61 | 3.12 |
| long texts | 1 | `parse` | 8.20 | 0.09 | 89.11 |
| long texts | 1 | `dumpJson` | 8.36 | 3.22 | 2.59 |
| long texts | 1 | `dump` | 7.02 | 0.07 | 96.90 |
| long texts | 1,000 | `parseJson` | 12657.00 | 4807.00 | 2.63 |
| long texts | 1,000 | `parse` | 6503.04 | 76.77 | 84.71 |
| long texts | 1,000 | `dumpJson` | 7241.46 | 2825.25 | 2.56 |
| long texts | 1,000 | `dump` | 6690.88 | 68.98 | 97.00 |
| type check | 1 | `parseJson` | 2.58 | 0.37 | 7.07 |
| type check | 1 | `parse` | 3.00 | 0.26 | 11.31 |
| type check | 1 | `dumpJson` | 2.10 | 0.34 | 6.12 |
| type check | 1 | `dump` | 2.08 | 0.22 | 9.50 |
| type check | 1,000 | `parseJson` | 850.79 | 280.56 | 3.03 |
| type check | 1,000 | `parse` | 1199.71 | 186.92 | 6.42 |
| type check | 1,000 | `dumpJson` | 1321.54 | 307.21 | 4.30 |
| type check | 1,000 | `dump` | 1551.17 | 277.75 | 5.58 |
