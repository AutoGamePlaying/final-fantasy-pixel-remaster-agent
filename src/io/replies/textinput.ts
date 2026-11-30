/**
 * `query("textinput")`: the naming-box input fields on screen (bridge 0.10.0). Only a real
 * keyboard/`TextEnter` can submit the field; the gamepad's Enter does not type into it.
 */

import {
  booleanOrFalse,
  listOrEmpty,
  nameOrNull,
  recordOrNull,
  replyMember,
  stringOrNull,
} from "./common.ts";

export interface TextInputField {
  /** Unity GameObject name of the input field. */
  readonly name: string | null;
  /** Current text in the box. */
  readonly text: string | null;
  /** True for the field that receives typing. */
  readonly focused: boolean;
}

export interface TextInput {
  /** True when at least one active input field is on screen. */
  readonly open: boolean;
  readonly fields: TextInputField[];
}

export function parseTextInput(reply: unknown): TextInput {
  const body = recordOrNull(replyMember(reply, "textinput", "查输入框"), "textinput", "查输入框");
  if (body === null) return { open: false, fields: [] };
  return {
    open: booleanOrFalse(body.open, "textinput.open", "查输入框"),
    fields: listOrEmpty(body.fields, "textinput.fields", "查输入框").map((item, index) => {
      const row = recordOrNull(item, `textinput.fields[${index}]`, "查输入框");
      if (row === null) throw new Error(`查输入框失败:textinput.fields[${index}] 不是对象`);
      return {
        name: nameOrNull(row.name, `textinput.fields[${index}].name`, "查输入框"),
        text: stringOrNull(row.text, `textinput.fields[${index}].text`, "查输入框"),
        focused: booleanOrFalse(row.focused, `textinput.fields[${index}].focused`, "查输入框"),
      };
    }),
  };
}
