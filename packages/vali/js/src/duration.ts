const SECOND = 1_000_000n;
const MINUTE = 60n * SECOND;
const HOUR = 60n * MINUTE;
const DAY = 24n * HOUR;
const MAX = (1n << 63n) - 1n;

/** A time span: a whole number of microseconds, which does not change. */
export class Duration {
  readonly micros: bigint;

  private constructor(micros: bigint) {
    if (micros < -MAX - 1n || micros > MAX) throw new RangeError("a Duration has 64 bits of microseconds at most");
    this.micros = micros;
    Object.freeze(this);
  }

  static fromMicros(micros: bigint): Duration {
    return new Duration(micros);
  }

  /** Reads `[-][D ]HH:MM:SS[.ffffff]`, the form of `toString`, and `PT1H30M`. */
  static parse(text: string): Duration {
    const found =
      /^(?<sign>[+-]?)(?:(?<d>\d+) )?(?<h>\d+):(?<m>[0-5]\d):(?<s>[0-5]\d)(?:\.(?<f>\d{1,6}))?$/.exec(text) ??
      /^(?<sign>[+-]?)PT(?=\d)(?:(?<h>\d+)H)?(?:(?<m>\d+)M)?(?:(?<s>\d+)(?:\.(?<f>\d{1,6}))?S)?$/.exec(text);
    if (!found) throw new RangeError("a duration has the form [-][D ]HH:MM:SS[.ffffff] or PT1H30M");
    const { sign, d = 0, h = 0, m = 0, s = 0, f = "" } = found.groups!;
    const micros = BigInt(d) * DAY + BigInt(h) * HOUR + BigInt(m) * MINUTE + BigInt(s) * SECOND + BigInt(f.padEnd(6, "0"));
    return new Duration(sign === "-" ? -micros : micros);
  }

  toString(): string {
    const micros = this.micros < 0n ? -this.micros : this.micros;
    const two = (n: bigint) => String(n).padStart(2, "0");
    const days = micros / DAY;
    const fraction = micros % SECOND;
    return [
      this.micros < 0n ? "-" : "",
      days ? `${days} ` : "",
      `${two((micros % DAY) / HOUR)}:${two((micros % HOUR) / MINUTE)}:${two((micros % MINUTE) / SECOND)}`,
      fraction ? `.${String(fraction).padStart(6, "0")}` : "",
    ].join("");
  }

  toJSON(): string {
    return this.toString();
  }
}
