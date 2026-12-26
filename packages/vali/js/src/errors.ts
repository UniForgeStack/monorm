export interface Issue {
  /** The keys and the indexes from the root to the value. */
  readonly path: readonly (string | number)[];
  readonly code: string;
  readonly parameters: { readonly [name: string]: unknown };
  /** A text in English. It does not hold the input value. */
  readonly message: string;
}

const line = ({ path, message }: Issue): string => {
  const place = path.map((part) => (typeof part === "number" ? `[${part}]` : `.${part}`)).join("");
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
