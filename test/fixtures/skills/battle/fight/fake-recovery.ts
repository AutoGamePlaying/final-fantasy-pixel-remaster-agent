/**
 * The field item menu plus the `wait` op patchUp sends after a battle. GameIO's typed client
 * needs the reply, and the shared FakeItemMenu already models the menu down to the grid cursor.
 */

import type { Fields, Reply } from "../../../../../src/io/index.ts";
import { FakeItemMenu } from "../../menu/fake-item-menu.ts";

export class FakeRecovery extends FakeItemMenu {
  protected override answerSend(op: string, fields: Fields): Reply {
    if (op === "wait") return { ok: true, pos: { state: "Player", map: 1, cell: [1, 1] } };
    return super.answerSend(op, fields);
  }
}
