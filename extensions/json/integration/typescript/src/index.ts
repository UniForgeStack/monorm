/** Typed Json fields: the validator checks each value that is written and types each value that loads. */
import { FieldAdapterError } from "monorm";

/** One problem that the validator found. It holds no input value. */
export interface JsonIssue {
  readonly path: readonly (string | number)[];
  readonly code: string;
  readonly parameters: { readonly [name: string]: unknown };
  readonly message: string;
}

/** A value or a stored JSON does not match its type, or the type cannot be used. The error holds no input value, because the value can be a secret. */
export class JsonError extends FieldAdapterError {
  constructor(message: string, readonly model: string, readonly field: string, readonly issues: readonly JsonIssue[] = []) {
    super(message);
  }
}
