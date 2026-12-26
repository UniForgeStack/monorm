export interface Issue {
  /** The keys and the indexes from the root to the value. */
  readonly path: readonly (string | number)[];
  readonly code: string;
  readonly parameters: { readonly [name: string]: unknown };
  /** A text in English. It does not hold the input value. */
  readonly message: string;
}

/** Another key can have a line break, and one issue is one line. */
const quoted = (key: string): string =>
  JSON.stringify(key).replace(/[\u007f-\uffff]/g, (unit) => `\\u${unit.charCodeAt(0).toString(16).padStart(4, "0")}`);

const step = (part: string | number): string => {
  if (typeof part === "number") return `[${part}]`;
  return /^[A-Za-z_][A-Za-z0-9_]*$/.test(part) ? `.${part}` : `[${quoted(part)}]`;
};

const line = ({ path, message }: Issue): string => {
  const place = path.map(step).join("");
  return place ? `${place.replace(/^\./, "")}: ${message}` : message;
};

/** The data does not have the form of its type. */
export class ValidationError extends Error {
  readonly issues: readonly Issue[];

  constructor(issues: readonly Issue[]) {
    super(issues.map(line).join("\n"));
    this.issues = issues;
  }

  static {
    Object.defineProperty(this.prototype, "name", { value: "ValidationError", configurable: true, writable: true });
  }
}
