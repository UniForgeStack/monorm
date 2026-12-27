# Results of `vali`

Each number is measured: the best time of one call. Darwin arm64, load at the start: 4.02 5.71 6.86.

## Python

| Case | Items | Operation | vali µs | Pydantic µs | msgspec µs | vali / Pydantic | vali / msgspec | Fast path |
|---|---:|---|---:|---:|---:|---:|---:|---|
| users | 1 | `parse_json` | 1.02 | 2.40 | 1.21 | 0.42 | 0.84 | yes |
| users | 1 | `parse` | 0.67 | 1.79 | 1.25 | 0.38 | 0.54 | yes |
| users | 1 | `dump_json` | 0.51 | 1.61 | 0.36 | 0.31 | 1.42 | yes |
| users | 1 | `dump` | 0.87 | 2.63 | 0.86 | 0.33 | 1.02 | yes |
| users | 1,000 | `parse_json` | 1169.29 | 3967.17 | 1729.79 | 0.29 | 0.68 | yes |
| 8 threads | 1,000 | `parse_json` | 21793.63 | 59931.38 | 31169.29 | 0.36 | 0.70 | yes |
| users | 1,000 | `parse` | 917.83 | 3953.33 | 1864.71 | 0.23 | 0.49 | yes |
| 8 threads | 1,000 | `parse` | 12765.25 | 35479.04 | 15011.92 | 0.36 | 0.85 | yes |
| users | 1,000 | `dump_json` | 338.42 | 859.54 | 237.06 | 0.39 | 1.43 | yes |
| 8 threads | 1,000 | `dump_json` | 2994.04 | 10364.37 | 3561.29 | 0.29 | 0.84 | yes |
| users | 1,000 | `dump` | 870.46 | 2185.21 | 770.92 | 0.40 | 1.13 | yes |
| 8 threads | 1,000 | `dump` | 11510.50 | 22164.58 | 9137.25 | 0.52 | 1.26 | yes |
| dates | 1 | `parse_json` | 1.61 | 2.91 | 1.09 | 0.55 | 1.49 | yes |
| dates | 1 | `parse` | 0.58 | 1.18 | 0.65 | 0.49 | 0.89 | yes |
| dates | 1 | `dump_json` | 1.26 | 3.54 | 0.63 | 0.35 | 2.00 | yes |
| dates | 1 | `dump` | 0.37 | 0.86 | 0.33 | 0.43 | 1.10 | yes |
| dates | 1,000 | `parse_json` | 1306.92 | 2887.21 | 1155.83 | 0.45 | 1.13 | yes |
| dates | 1,000 | `parse` | 466.92 | 1063.54 | 259.72 | 0.44 | 1.80 | yes |
| dates | 1,000 | `dump_json` | 464.21 | 1011.62 | 219.71 | 0.46 | 2.11 | yes |
| dates | 1,000 | `dump` | 247.35 | 318.92 | 134.32 | 0.78 | 1.84 | yes |
| union | 1 | `parse_json` | 2.63 | 1.63 | 0.33 | 1.61 | 7.87 | no |
| union | 1 | `parse` | 2.45 | 1.17 | 0.57 | 2.10 | 4.33 | no |
| union | 1 | `dump_json` | 2.34 | 1.73 | 0.17 | 1.35 | 13.53 | no |
| union | 1 | `dump` | 2.15 | 1.14 | 0.40 | 1.89 | 5.44 | no |
| union | 1,000 | `parse_json` | 5186.17 | 3202.83 | 635.72 | 1.62 | 8.16 | no |
| union | 1,000 | `parse` | 3185.25 | 1451.67 | 297.81 | 2.19 | 10.70 | no |
| union | 1,000 | `dump_json` | 1925.67 | 889.12 | 75.21 | 2.17 | 25.60 | no |
| union | 1,000 | `dump` | 1819.04 | 930.83 | 179.52 | 1.95 | 10.13 | no |
| defaults | 1 | `parse_json` | 0.41 | 1.19 | 0.22 | 0.34 | 1.87 | yes |
| defaults | 1 | `parse` | 0.28 | 0.79 | 0.47 | 0.35 | 0.60 | yes |
| defaults | 1 | `dump_json` | 0.32 | 1.10 | 0.23 | 0.29 | 1.39 | yes |
| defaults | 1 | `dump` | 0.28 | 0.89 | 0.34 | 0.31 | 0.84 | yes |
| defaults | 1,000 | `parse_json` | 319.24 | 1035.92 | 235.19 | 0.31 | 1.36 | yes |
| defaults | 1,000 | `parse` | 120.03 | 564.88 | 117.42 | 0.21 | 1.02 | yes |
| defaults | 1,000 | `dump_json` | 134.79 | 382.38 | 120.49 | 0.35 | 1.12 | yes |
| defaults | 1,000 | `dump` | 179.79 | 409.25 | 162.13 | 0.44 | 1.11 | yes |
| unknown key | 1 | `parse_json` | 2.01 | 3.39 | 1.65 | 0.60 | 1.22 | yes |
| unknown key | 1 | `parse` | 2.21 | 4.92 | 3.42 | 0.45 | 0.65 | yes |
| unknown key | 1 | `dump_json` | 0.97 | 3.04 | 0.68 | 0.32 | 1.43 | yes |
| unknown key | 1 | `dump` | 0.55 | 1.38 | 0.54 | 0.40 | 1.02 | yes |
| unknown key | 1,000 | `parse_json` | 1373.21 | 2867.33 | 1280.67 | 0.48 | 1.07 | yes |
| unknown key | 1,000 | `parse` | 822.63 | 2274.67 | 1141.04 | 0.36 | 0.72 | yes |
| unknown key | 1,000 | `dump_json` | 505.13 | 2391.00 | 541.56 | 0.21 | 0.93 | yes |
| unknown key | 1,000 | `dump` | 1210.71 | 2597.25 | 1029.67 | 0.47 | 1.18 | yes |
| long texts | 1 | `parse_json` | 3.57 | 4.34 | 3.59 | 0.82 | 0.99 | yes |
| long texts | 1 | `parse` | 0.29 | 0.73 | 0.46 | 0.39 | 0.63 | yes |
| long texts | 1 | `dump_json` | 2.02 | 4.52 | 1.60 | 0.45 | 1.26 | yes |
| long texts | 1 | `dump` | 0.22 | 0.79 | 0.30 | 0.28 | 0.75 | yes |
| long texts | 1,000 | `parse_json` | 4142.29 | 4984.38 | 3584.04 | 0.83 | 1.16 | yes |
| long texts | 1,000 | `parse` | 94.42 | 376.75 | 89.88 | 0.25 | 1.05 | yes |
| long texts | 1,000 | `dump_json` | 1646.08 | 2360.62 | 1640.00 | 0.70 | 1.00 | yes |
| long texts | 1,000 | `dump` | 109.40 | 241.25 | 95.63 | 0.45 | 1.14 | yes |
| type check | 1 | `parse_json` | 1.34 | 0.97 | 0.19 | 1.38 | 6.89 | no |
| type check | 1 | `parse` | 1.33 | 0.83 | 0.50 | 1.61 | 2.69 | no |
| type check | 1 | `dump_json` | 1.20 | 0.93 | 0.12 | 1.29 | 10.28 | no |
| type check | 1 | `dump` | 1.03 | 0.76 | 0.29 | 1.36 | 3.54 | no |
| type check | 1,000 | `parse_json` | 1223.00 | 729.54 | 199.01 | 1.68 | 6.15 | no |
| type check | 1,000 | `parse` | 1354.67 | 782.63 | 181.50 | 1.73 | 7.46 | no |
| type check | 1,000 | `dump_json` | 783.96 | 204.85 | 33.38 | 3.83 | 23.49 | no |
| type check | 1,000 | `dump` | 1263.17 | 350.23 | 117.46 | 3.61 | 10.75 | no |
| one issue | 1 | `parse_json` | 6.63 | 3.19 | 0.74 | 2.08 | 8.91 | no |
| one issue | 1 | `parse` | 12.43 | 4.99 | 3.36 | 2.49 | 3.70 | no |
| one issue | 1,000 | `parse_json` | 6291.17 | 4015.96 | 1896.38 | 1.57 | 3.32 | no |
| one issue | 1,000 | `parse` | 5625.50 | 2274.46 | 963.50 | 2.47 | 5.84 | no |

## node

| Case | Items | Operation | vali µs | Zod µs | vali / Zod |
|---|---:|---|---:|---:|---:|
| users | 1 | `parseJson` | 8.72 | 1.91 | 4.56 |
| users | 1 | `parse` | 17.88 | 1.46 | 12.21 |
| users | 1 | `dumpJson` | 7.72 | 0.76 | 10.16 |
| users | 1 | `dump` | 10.83 | 0.39 | 28.10 |
| users | 1,000 | `parseJson` | 7560.17 | 2260.67 | 3.34 |
| users | 1,000 | `parse` | 9850.87 | 1027.42 | 9.59 |
| users | 1,000 | `dumpJson` | 7141.96 | 663.58 | 10.76 |
| users | 1,000 | `dump` | 17553.00 | 733.58 | 23.93 |
| union | 1 | `parseJson` | 3.67 | 0.74 | 4.98 |
| union | 1 | `parse` | 9.49 | 0.57 | 16.68 |
| union | 1 | `dumpJson` | 3.70 | 0.25 | 14.55 |
| union | 1 | `dump` | 4.75 | 0.15 | 31.84 |
| union | 1,000 | `parseJson` | 2252.67 | 715.83 | 3.15 |
| union | 1,000 | `parse` | 5450.17 | 345.79 | 15.76 |
| union | 1,000 | `dumpJson` | 2772.54 | 299.50 | 9.26 |
| union | 1,000 | `dump` | 9334.33 | 372.96 | 25.03 |
| defaults | 1 | `parseJson` | 6.40 | 0.65 | 9.78 |
| defaults | 1 | `parse` | 11.06 | 0.46 | 23.98 |
| defaults | 1 | `dumpJson` | 10.78 | 1.16 | 9.28 |
| defaults | 1 | `dump` | 14.70 | 0.75 | 19.57 |
| defaults | 1,000 | `parseJson` | 3730.42 | 767.71 | 4.86 |
| defaults | 1,000 | `parse` | 6130.21 | 435.94 | 14.06 |
| defaults | 1,000 | `dumpJson` | 8058.33 | 690.12 | 11.68 |
| defaults | 1,000 | `dump` | 4691.83 | 244.65 | 19.18 |
| unknown key | 1 | `parseJson` | 8.85 | 2.23 | 3.97 |
| unknown key | 1 | `parse` | 16.74 | 1.26 | 13.30 |
| unknown key | 1 | `dumpJson` | 7.73 | 0.76 | 10.19 |
| unknown key | 1 | `dump` | 22.49 | 1.04 | 21.67 |
| unknown key | 1,000 | `parseJson` | 18096.54 | 4770.50 | 3.79 |
| unknown key | 1,000 | `parse` | 13525.46 | 1016.00 | 13.31 |
| unknown key | 1,000 | `dumpJson` | 7342.25 | 919.29 | 7.99 |
| unknown key | 1,000 | `dump` | 26213.04 | 1196.33 | 21.91 |
| long texts | 1 | `parseJson` | 24.91 | 7.10 | 3.51 |
| long texts | 1 | `parse` | 24.49 | 0.19 | 126.43 |
| long texts | 1 | `dumpJson` | 9.22 | 1.64 | 5.62 |
| long texts | 1 | `dump` | 7.73 | 0.06 | 122.59 |
| long texts | 1,000 | `parseJson` | 26882.00 | 8346.83 | 3.22 |
| long texts | 1,000 | `parse` | 22290.00 | 144.71 | 154.03 |
| long texts | 1,000 | `dumpJson` | 25761.17 | 4961.33 | 5.19 |
| long texts | 1,000 | `dump` | 19561.21 | 101.48 | 192.76 |
| type check | 1 | `parseJson` | 4.92 | 1.33 | 3.68 |
| type check | 1 | `parse` | 6.10 | 0.78 | 7.79 |
| type check | 1 | `dumpJson` | 2.62 | 0.36 | 7.21 |
| type check | 1 | `dump` | 5.77 | 0.59 | 9.78 |
| type check | 1,000 | `parseJson` | 1126.00 | 405.13 | 2.78 |
| type check | 1,000 | `parse` | 1740.38 | 299.13 | 5.82 |
| type check | 1,000 | `dumpJson` | 3636.42 | 1012.62 | 3.59 |
| type check | 1,000 | `dump` | 4964.58 | 805.67 | 6.16 |

## bun

| Case | Items | Operation | vali µs | Zod µs | vali / Zod |
|---|---:|---|---:|---:|---:|
| users | 1 | `parseJson` | 7.17 | 1.11 | 6.44 |
| users | 1 | `parse` | 10.80 | 0.62 | 17.48 |
| users | 1 | `dumpJson` | 6.82 | 0.74 | 9.25 |
| users | 1 | `dump` | 8.65 | 0.30 | 28.74 |
| users | 1,000 | `parseJson` | 4682.92 | 1058.08 | 4.43 |
| users | 1,000 | `parse` | 19075.92 | 1586.29 | 12.03 |
| users | 1,000 | `dumpJson` | 14833.75 | 1103.71 | 13.44 |
| users | 1,000 | `dump` | 17684.92 | 891.00 | 19.85 |
| union | 1 | `parseJson` | 2.79 | 0.37 | 7.59 |
| union | 1 | `parse` | 3.80 | 0.21 | 18.34 |
| union | 1 | `dumpJson` | 3.14 | 0.24 | 12.88 |
| union | 1 | `dump` | 4.97 | 0.16 | 31.06 |
| union | 1,000 | `parseJson` | 2021.46 | 467.33 | 4.33 |
| union | 1,000 | `parse` | 5866.58 | 462.79 | 12.68 |
| union | 1,000 | `dumpJson` | 3244.46 | 473.46 | 6.85 |
| union | 1,000 | `dump` | 6855.37 | 493.75 | 13.88 |
| defaults | 1 | `parseJson` | 5.77 | 0.37 | 15.45 |
| defaults | 1 | `parse` | 7.70 | 0.34 | 22.37 |
| defaults | 1 | `dumpJson` | 4.54 | 0.40 | 11.40 |
| defaults | 1 | `dump` | 12.38 | 0.56 | 22.27 |
| defaults | 1,000 | `parseJson` | 3656.29 | 596.56 | 6.13 |
| defaults | 1,000 | `parse` | 4261.25 | 316.56 | 13.46 |
| defaults | 1,000 | `dumpJson` | 2429.13 | 284.21 | 8.55 |
| defaults | 1,000 | `dump` | 7590.54 | 447.98 | 16.94 |
| unknown key | 1 | `parseJson` | 7.62 | 1.36 | 5.61 |
| unknown key | 1 | `parse` | 20.22 | 1.10 | 18.36 |
| unknown key | 1 | `dumpJson` | 17.45 | 1.52 | 11.45 |
| unknown key | 1 | `dump` | 11.72 | 0.40 | 29.13 |
| unknown key | 1,000 | `parseJson` | 16773.62 | 3205.33 | 5.23 |
| unknown key | 1,000 | `parse` | 22157.92 | 1699.96 | 13.03 |
| unknown key | 1,000 | `dumpJson` | 16667.46 | 1614.17 | 10.33 |
| unknown key | 1,000 | `dump` | 19000.58 | 916.92 | 20.72 |
| long texts | 1 | `parseJson` | 20.61 | 6.88 | 2.99 |
| long texts | 1 | `parse` | 6.14 | 0.08 | 75.60 |
| long texts | 1 | `dumpJson` | 11.51 | 4.14 | 2.78 |
| long texts | 1 | `dump` | 9.05 | 0.09 | 97.56 |
| long texts | 1,000 | `parseJson` | 10772.88 | 3804.12 | 2.83 |
| long texts | 1,000 | `parse` | 5529.75 | 57.56 | 96.08 |
| long texts | 1,000 | `dumpJson` | 7172.96 | 2511.96 | 2.86 |
| long texts | 1,000 | `dump` | 5543.96 | 49.07 | 112.98 |
| type check | 1 | `parseJson` | 1.68 | 0.27 | 6.32 |
| type check | 1 | `parse` | 2.20 | 0.19 | 11.34 |
| type check | 1 | `dumpJson` | 1.88 | 0.27 | 6.98 |
| type check | 1 | `dump` | 2.07 | 0.22 | 9.54 |
| type check | 1,000 | `parseJson` | 799.62 | 245.03 | 3.26 |
| type check | 1,000 | `parse` | 1177.79 | 175.82 | 6.70 |
| type check | 1,000 | `dumpJson` | 1081.29 | 244.53 | 4.42 |
| type check | 1,000 | `dump` | 1152.04 | 203.10 | 5.67 |
