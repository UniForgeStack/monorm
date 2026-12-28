# Results of `vali`

Each number is measured: the best time of one call. Darwin arm64, load at the start: 3.82 6.13 5.86.

## Python

| Case | Items | Operation | vali µs | Pydantic µs | msgspec µs | vali / Pydantic | vali / msgspec | Fast path |
|---|---:|---|---:|---:|---:|---:|---:|---|
| users | 1 | `parse_json` | 1.04 | 2.42 | 1.17 | 0.43 | 0.89 | yes |
| users | 1 | `parse` | 0.81 | 2.32 | 1.44 | 0.35 | 0.57 | yes |
| users | 1 | `dump_json` | 0.51 | 1.79 | 0.40 | 0.28 | 1.27 | yes |
| users | 1 | `dump` | 1.08 | 2.66 | 1.04 | 0.40 | 1.03 | yes |
| users | 1,000 | `parse_json` | 958.37 | 2492.46 | 1343.75 | 0.38 | 0.71 | yes |
| 8 threads | 1,000 | `parse_json` | 16563.79 | 31062.96 | 13049.29 | 0.53 | 1.27 | yes |
| users | 1,000 | `parse` | 952.62 | 2871.54 | 1137.29 | 0.33 | 0.84 | yes |
| 8 threads | 1,000 | `parse` | 6363.96 | 20436.83 | 11539.08 | 0.31 | 0.55 | yes |
| users | 1,000 | `dump_json` | 302.58 | 873.12 | 229.75 | 0.35 | 1.32 | yes |
| 8 threads | 1,000 | `dump_json` | 2592.12 | 7262.17 | 2005.12 | 0.36 | 1.29 | yes |
| users | 1,000 | `dump` | 463.08 | 898.96 | 380.15 | 0.52 | 1.22 | yes |
| 8 threads | 1,000 | `dump` | 4555.75 | 11537.62 | 4420.79 | 0.39 | 1.03 | yes |
| dates | 1 | `parse_json` | 0.85 | 1.52 | 0.55 | 0.55 | 1.55 | yes |
| dates | 1 | `parse` | 0.44 | 0.85 | 0.49 | 0.52 | 0.90 | yes |
| dates | 1 | `dump_json` | 0.63 | 1.81 | 0.31 | 0.35 | 2.00 | yes |
| dates | 1 | `dump` | 0.36 | 0.86 | 0.33 | 0.42 | 1.10 | yes |
| dates | 1,000 | `parse_json` | 623.46 | 1019.50 | 543.62 | 0.61 | 1.15 | yes |
| dates | 1,000 | `parse` | 235.58 | 515.83 | 130.51 | 0.46 | 1.81 | yes |
| dates | 1,000 | `dump_json` | 453.04 | 988.87 | 206.65 | 0.46 | 2.19 | yes |
| dates | 1,000 | `dump` | 244.77 | 316.58 | 129.29 | 0.77 | 1.89 | yes |
| union | 1 | `parse_json` | 0.49 | 1.47 | 0.28 | 0.34 | 1.75 | yes |
| union | 1 | `parse` | 0.40 | 1.19 | 0.56 | 0.33 | 0.71 | yes |
| union | 1 | `dump_json` | 0.27 | 1.54 | 0.15 | 0.17 | 1.79 | yes |
| union | 1 | `dump` | 0.29 | 1.08 | 0.35 | 0.27 | 0.84 | yes |
| union | 1,000 | `parse_json` | 288.04 | 1195.46 | 238.75 | 0.24 | 1.21 | yes |
| union | 1,000 | `parse` | 238.67 | 993.12 | 221.75 | 0.24 | 1.08 | yes |
| union | 1,000 | `dump_json` | 96.55 | 736.50 | 66.74 | 0.13 | 1.45 | yes |
| union | 1,000 | `dump` | 191.85 | 595.75 | 172.01 | 0.32 | 1.12 | yes |
| defaults | 1 | `parse_json` | 0.33 | 0.96 | 0.17 | 0.35 | 1.96 | yes |
| defaults | 1 | `parse` | 0.29 | 0.79 | 0.46 | 0.37 | 0.64 | yes |
| defaults | 1 | `dump_json` | 0.56 | 2.17 | 0.44 | 0.26 | 1.27 | yes |
| defaults | 1 | `dump` | 0.32 | 0.95 | 0.36 | 0.34 | 0.90 | yes |
| defaults | 1,000 | `parse_json` | 125.00 | 517.33 | 120.49 | 0.24 | 1.04 | yes |
| defaults | 1,000 | `parse` | 183.30 | 869.25 | 178.44 | 0.21 | 1.03 | yes |
| defaults | 1,000 | `dump_json` | 251.03 | 569.67 | 185.25 | 0.44 | 1.36 | yes |
| defaults | 1,000 | `dump` | 210.65 | 463.75 | 171.86 | 0.45 | 1.23 | yes |
| unknown key | 1 | `parse_json` | 1.57 | 2.62 | 1.25 | 0.60 | 1.26 | yes |
| unknown key | 1 | `parse` | 1.70 | 3.50 | 1.92 | 0.48 | 0.88 | yes |
| unknown key | 1 | `dump_json` | 0.60 | 2.07 | 0.45 | 0.29 | 1.34 | yes |
| unknown key | 1 | `dump` | 1.13 | 2.73 | 1.06 | 0.41 | 1.07 | yes |
| unknown key | 1,000 | `parse_json` | 3775.42 | 6382.17 | 3178.08 | 0.59 | 1.19 | yes |
| unknown key | 1,000 | `parse` | 1028.50 | 3612.96 | 1829.25 | 0.28 | 0.56 | yes |
| unknown key | 1,000 | `dump_json` | 325.04 | 869.08 | 235.23 | 0.37 | 1.38 | yes |
| unknown key | 1,000 | `dump` | 653.75 | 1372.79 | 511.79 | 0.48 | 1.28 | yes |
| long texts | 1 | `parse_json` | 3.72 | 4.41 | 3.60 | 0.84 | 1.03 | yes |
| long texts | 1 | `parse` | 0.30 | 0.73 | 0.46 | 0.42 | 0.66 | yes |
| long texts | 1 | `dump_json` | 1.49 | 3.99 | 1.40 | 0.37 | 1.06 | yes |
| long texts | 1 | `dump` | 0.22 | 0.76 | 0.29 | 0.29 | 0.76 | yes |
| long texts | 1,000 | `parse_json` | 5481.87 | 5634.83 | 3282.04 | 0.97 | 1.67 | yes |
| long texts | 1,000 | `parse` | 194.15 | 761.04 | 228.01 | 0.26 | 0.85 | yes |
| long texts | 1,000 | `dump_json` | 1628.87 | 3107.46 | 1665.50 | 0.52 | 0.98 | yes |
| long texts | 1,000 | `dump` | 127.36 | 270.31 | 109.42 | 0.47 | 1.16 | yes |
| type check | 1 | `parse_json` | 0.59 | 1.24 | 0.22 | 0.47 | 2.68 | yes |
| type check | 1 | `parse` | 0.43 | 0.83 | 0.50 | 0.52 | 0.86 | yes |
| type check | 1 | `dump_json` | 0.21 | 0.93 | 0.11 | 0.23 | 1.87 | yes |
| type check | 1 | `dump` | 0.21 | 0.76 | 0.29 | 0.28 | 0.74 | yes |
| type check | 1,000 | `parse_json` | 288.02 | 848.25 | 225.13 | 0.34 | 1.28 | yes |
| type check | 1,000 | `parse` | 216.00 | 635.54 | 166.61 | 0.34 | 1.30 | yes |
| type check | 1,000 | `dump_json` | 69.90 | 273.04 | 44.16 | 0.26 | 1.58 | yes |
| type check | 1,000 | `dump` | 96.53 | 222.92 | 86.99 | 0.43 | 1.11 | yes |
| now | 1 | `parse_json` | 0.43 | 1.28 | 0.45 | 0.34 | 0.96 | yes |
| now | 1 | `parse` | 0.39 | 1.02 | 0.75 | 0.38 | 0.52 | yes |
| now | 1 | `dump_json` | 0.37 | 1.34 | 0.13 | 0.28 | 2.83 | yes |
| now | 1 | `dump` | 0.22 | 0.76 | 0.29 | 0.29 | 0.77 | yes |
| now | 1,000 | `parse_json` | 114.00 | 744.21 | 375.58 | 0.15 | 0.30 | yes |
| now | 1,000 | `parse` | 84.04 | 667.56 | 349.94 | 0.13 | 0.24 | yes |
| now | 1,000 | `dump_json` | 197.37 | 567.08 | 48.59 | 0.35 | 4.06 | yes |
| now | 1,000 | `dump` | 104.96 | 224.81 | 89.23 | 0.47 | 1.18 | yes |
| map | 1 | `parse_json` | 0.79 | 1.37 | 0.37 | 0.58 | 2.13 | yes |
| map | 1 | `parse` | 0.47 | 0.95 | 0.58 | 0.49 | 0.80 | yes |
| map | 1 | `dump_json` | 0.41 | 1.21 | 0.27 | 0.34 | 1.53 | yes |
| map | 1 | `dump` | 0.38 | 0.98 | 0.43 | 0.39 | 0.89 | yes |
| map | 1,000 | `parse_json` | 663.17 | 1001.46 | 414.52 | 0.66 | 1.60 | yes |
| map | 1,000 | `parse` | 299.29 | 640.67 | 244.65 | 0.47 | 1.22 | yes |
| map | 1,000 | `dump_json` | 250.35 | 481.75 | 132.06 | 0.52 | 1.90 | yes |
| map | 1,000 | `dump` | 291.79 | 465.42 | 245.19 | 0.63 | 1.19 | yes |
| extra keys | 1 | `parse_json` | 0.90 | 1.45 |  | 0.62 |  | yes |
| extra keys | 1 | `parse` | 0.62 | 1.09 |  | 0.57 |  | yes |
| extra keys | 1 | `dump_json` | 0.69 | 1.87 |  | 0.37 |  | yes |
| extra keys | 1 | `dump` | 0.46 | 1.02 |  | 0.45 |  | yes |
| extra keys | 1,000 | `parse_json` | 695.67 | 972.17 |  | 0.72 |  | yes |
| extra keys | 1,000 | `parse` | 324.46 | 626.88 |  | 0.52 |  | yes |
| extra keys | 1,000 | `dump_json` | 267.85 | 408.29 |  | 0.66 |  | yes |
| extra keys | 1,000 | `dump` | 313.00 | 495.00 |  | 0.63 |  | yes |
| hook | 1 | `parse_json` | 0.82 | 1.04 | 0.24 | 0.79 | 3.47 | yes |
| hook | 1 | `parse` | 0.76 | 0.83 | 0.51 | 0.92 | 1.49 | yes |
| hook | 1 | `dump_json` | 0.21 | 0.93 | 0.10 | 0.23 | 2.13 | yes |
| hook | 1 | `dump` | 0.22 | 0.76 | 0.29 | 0.29 | 0.76 | yes |
| hook | 1,000 | `parse_json` | 398.54 | 678.25 | 198.04 | 0.59 | 2.01 | yes |
| hook | 1,000 | `parse` | 333.71 | 473.50 | 140.43 | 0.70 | 2.38 | yes |
| hook | 1,000 | `dump_json` | 56.23 | 218.90 | 40.60 | 0.26 | 1.38 | yes |
| hook | 1,000 | `dump` | 103.11 | 226.04 | 88.80 | 0.46 | 1.16 | yes |
| type hook | 1 | `parse_json` | 0.68 | 1.03 | 0.20 | 0.66 | 3.47 | yes |
| type hook | 1 | `parse` | 0.62 | 0.84 | 0.51 | 0.74 | 1.22 | yes |
| type hook | 1 | `dump_json` | 0.21 | 0.93 | 0.11 | 0.22 | 1.85 | yes |
| type hook | 1 | `dump` | 0.21 | 0.75 | 0.29 | 0.28 | 0.75 | yes |
| type hook | 1,000 | `parse_json` | 323.87 | 640.12 | 168.85 | 0.51 | 1.92 | yes |
| type hook | 1,000 | `parse` | 266.96 | 488.67 | 128.75 | 0.55 | 2.07 | yes |
| type hook | 1,000 | `dump_json` | 50.60 | 205.79 | 33.05 | 0.25 | 1.53 | yes |
| type hook | 1,000 | `dump` | 97.18 | 224.17 | 87.33 | 0.43 | 1.11 | yes |
| list hook | 1 | `parse_json` | 0.94 | 1.20 | 0.34 | 0.78 | 2.75 | yes |
| list hook | 1 | `parse` | 0.80 | 0.91 | 0.55 | 0.88 | 1.45 | yes |
| list hook | 1 | `dump_json` | 0.26 | 0.97 | 0.16 | 0.26 | 1.61 | yes |
| list hook | 1 | `dump` | 0.32 | 0.87 | 0.34 | 0.36 | 0.93 | yes |
| list hook | 1,000 | `parse_json` | 576.79 | 895.75 | 307.25 | 0.64 | 1.88 | yes |
| list hook | 1,000 | `parse` | 443.08 | 579.38 | 199.17 | 0.76 | 2.22 | yes |
| list hook | 1,000 | `dump_json` | 112.65 | 305.90 | 70.59 | 0.37 | 1.60 | yes |
| list hook | 1,000 | `dump` | 188.54 | 337.25 | 151.96 | 0.56 | 1.24 | yes |
| one issue | 1 | `parse_json` | 6.65 | 3.17 | 0.78 | 2.10 | 8.53 | no |
| one issue | 1 | `parse` | 9.98 | 3.48 | 2.63 | 2.86 | 3.79 | no |
| one issue | 1,000 | `parse_json` | 4840.04 | 2714.58 | 1422.38 | 1.78 | 3.40 | no |
| one issue | 1,000 | `parse` | 4277.79 | 1591.21 | 981.12 | 2.69 | 4.36 | no |

## node

| Case | Items | Operation | vali µs | Zod µs | vali / Zod |
|---|---:|---|---:|---:|---:|
| users | 1 | `parseJson` | 8.29 | 1.85 | 4.47 |
| users | 1 | `parse` | 11.27 | 0.96 | 11.78 |
| users | 1 | `dumpJson` | 7.78 | 0.75 | 10.34 |
| users | 1 | `dump` | 10.85 | 0.39 | 28.16 |
| users | 1,000 | `parseJson` | 6720.87 | 2005.17 | 3.35 |
| users | 1,000 | `parse` | 9961.79 | 1119.79 | 8.90 |
| users | 1,000 | `dumpJson` | 7399.96 | 889.29 | 8.32 |
| users | 1,000 | `dump` | 10030.21 | 441.38 | 22.72 |
| union | 1 | `parseJson` | 3.71 | 0.76 | 4.91 |
| union | 1 | `parse` | 4.94 | 0.30 | 16.61 |
| union | 1 | `dumpJson` | 3.72 | 0.25 | 14.65 |
| union | 1 | `dump` | 4.78 | 0.15 | 32.18 |
| union | 1,000 | `parseJson` | 2184.58 | 711.54 | 3.07 |
| union | 1,000 | `parse` | 3616.92 | 308.21 | 11.74 |
| union | 1,000 | `dumpJson` | 2872.96 | 278.83 | 10.30 |
| union | 1,000 | `dump` | 9332.29 | 502.96 | 18.55 |
| defaults | 1 | `parseJson` | 4.57 | 0.45 | 10.12 |
| defaults | 1 | `parse` | 4.44 | 0.20 | 22.62 |
| defaults | 1 | `dumpJson` | 4.12 | 0.38 | 10.93 |
| defaults | 1 | `dump` | 5.37 | 0.26 | 20.89 |
| defaults | 1,000 | `parseJson` | 3870.42 | 669.54 | 5.78 |
| defaults | 1,000 | `parse` | 2394.46 | 160.48 | 14.92 |
| defaults | 1,000 | `dumpJson` | 2803.54 | 372.75 | 7.52 |
| defaults | 1,000 | `dump` | 4136.17 | 252.52 | 16.38 |
| unknown key | 1 | `parseJson` | 8.98 | 2.16 | 4.17 |
| unknown key | 1 | `parse` | 13.35 | 0.99 | 13.42 |
| unknown key | 1 | `dumpJson` | 7.91 | 0.75 | 10.61 |
| unknown key | 1 | `dump` | 10.93 | 0.39 | 28.23 |
| unknown key | 1,000 | `parseJson` | 7067.88 | 2105.42 | 3.36 |
| unknown key | 1,000 | `parse` | 11557.33 | 969.96 | 11.92 |
| unknown key | 1,000 | `dumpJson` | 7017.33 | 716.29 | 9.80 |
| unknown key | 1,000 | `dump` | 8990.71 | 401.62 | 22.39 |
| long texts | 1 | `parseJson` | 9.41 | 2.65 | 3.55 |
| long texts | 1 | `parse` | 7.94 | 0.06 | 127.04 |
| long texts | 1 | `dumpJson` | 9.02 | 1.66 | 5.44 |
| long texts | 1 | `dump` | 7.99 | 0.06 | 125.01 |
| long texts | 1,000 | `parseJson` | 13101.42 | 3759.96 | 3.48 |
| long texts | 1,000 | `parse` | 10236.42 | 62.16 | 164.68 |
| long texts | 1,000 | `dumpJson` | 10067.37 | 2069.67 | 4.86 |
| long texts | 1,000 | `dump` | 11491.50 | 68.96 | 166.64 |
| type check | 1 | `parseJson` | 2.47 | 0.52 | 4.71 |
| type check | 1 | `parse` | 3.20 | 0.31 | 10.19 |
| type check | 1 | `dumpJson` | 3.20 | 0.47 | 6.83 |
| type check | 1 | `dump` | 3.91 | 0.39 | 9.97 |
| type check | 1,000 | `parseJson` | 1099.13 | 402.25 | 2.73 |
| type check | 1,000 | `parse` | 2871.50 | 453.13 | 6.34 |
| type check | 1,000 | `dumpJson` | 1335.71 | 330.50 | 4.04 |
| type check | 1,000 | `dump` | 2913.87 | 433.67 | 6.72 |

## bun

| Case | Items | Operation | vali µs | Zod µs | vali / Zod |
|---|---:|---|---:|---:|---:|
| users | 1 | `parseJson` | 6.69 | 0.95 | 7.04 |
| users | 1 | `parse` | 9.27 | 0.52 | 17.73 |
| users | 1 | `dumpJson` | 6.28 | 0.53 | 11.75 |
| users | 1 | `dump` | 8.62 | 0.32 | 27.34 |
| users | 1,000 | `parseJson` | 5071.46 | 1160.58 | 4.37 |
| users | 1,000 | `parse` | 7643.71 | 616.79 | 12.39 |
| users | 1,000 | `dumpJson` | 7814.50 | 767.37 | 10.18 |
| users | 1,000 | `dump` | 14554.75 | 657.71 | 22.13 |
| union | 1 | `parseJson` | 2.90 | 0.38 | 7.68 |
| union | 1 | `parse` | 6.18 | 0.33 | 18.74 |
| union | 1 | `dumpJson` | 3.48 | 0.30 | 11.69 |
| union | 1 | `dump` | 8.28 | 0.28 | 29.06 |
| union | 1,000 | `parseJson` | 3536.58 | 873.75 | 4.05 |
| union | 1,000 | `parse` | 2769.42 | 199.98 | 13.85 |
| union | 1,000 | `dumpJson` | 2471.17 | 320.79 | 7.70 |
| union | 1,000 | `dump` | 2452.50 | 165.25 | 14.84 |
| defaults | 1 | `parseJson` | 2.36 | 0.18 | 12.91 |
| defaults | 1 | `parse` | 2.73 | 0.13 | 20.21 |
| defaults | 1 | `dumpJson` | 3.17 | 0.31 | 10.07 |
| defaults | 1 | `dump` | 4.07 | 0.20 | 20.40 |
| defaults | 1,000 | `parseJson` | 2704.67 | 550.96 | 4.91 |
| defaults | 1,000 | `parse` | 1697.08 | 117.81 | 14.41 |
| defaults | 1,000 | `dumpJson` | 3115.17 | 553.63 | 5.63 |
| defaults | 1,000 | `dump` | 6068.13 | 388.04 | 15.64 |
| unknown key | 1 | `parseJson` | 15.70 | 2.30 | 6.83 |
| unknown key | 1 | `parse` | 16.00 | 0.91 | 17.62 |
| unknown key | 1 | `dumpJson` | 8.75 | 0.76 | 11.56 |
| unknown key | 1 | `dump` | 17.55 | 0.61 | 28.83 |
| unknown key | 1,000 | `parseJson` | 14714.04 | 3741.87 | 3.93 |
| unknown key | 1,000 | `parse` | 7785.88 | 561.17 | 13.87 |
| unknown key | 1,000 | `dumpJson` | 7283.58 | 760.00 | 9.58 |
| unknown key | 1,000 | `dump` | 6317.00 | 353.00 | 17.90 |
| long texts | 1 | `parseJson` | 7.60 | 2.58 | 2.95 |
| long texts | 1 | `parse` | 5.54 | 0.07 | 81.75 |
| long texts | 1 | `dumpJson` | 8.00 | 3.12 | 2.56 |
| long texts | 1 | `dump` | 6.18 | 0.07 | 91.98 |
| long texts | 1,000 | `parseJson` | 18432.92 | 5355.00 | 3.44 |
| long texts | 1,000 | `parse` | 6155.46 | 65.78 | 93.57 |
| long texts | 1,000 | `dumpJson` | 11953.50 | 5606.21 | 2.13 |
| long texts | 1,000 | `dump` | 15131.88 | 151.07 | 100.17 |
| type check | 1 | `parseJson` | 3.47 | 0.57 | 6.04 |
| type check | 1 | `parse` | 3.76 | 0.31 | 12.21 |
| type check | 1 | `dumpJson` | 2.01 | 0.31 | 6.48 |
| type check | 1 | `dump` | 4.10 | 0.45 | 9.20 |
| type check | 1,000 | `parseJson` | 785.13 | 241.04 | 3.26 |
| type check | 1,000 | `parse` | 1169.21 | 181.27 | 6.45 |
| type check | 1,000 | `dumpJson` | 1065.29 | 245.50 | 4.34 |
| type check | 1,000 | `dump` | 1159.38 | 214.37 | 5.41 |
