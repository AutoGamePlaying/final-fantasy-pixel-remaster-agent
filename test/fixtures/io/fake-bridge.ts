/**
 * A local stand-in for the game's bridge plugin, used by tests only (never a real machine).
 * It serves /v1/health, /v1/query, /v1/command and /v1/stream with the same Bearer check and
 * hello-then-reply shape. The WebSocket server is hand-rolled on node:http because the project
 * has no `ws` dependency and the tests must not add one.
 */

import { createHash } from "node:crypto";
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import type { Duplex } from "node:stream";

const WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const OP_TEXT = 0x1;
const OP_BINARY = 0x2;
const OP_CLOSE = 0x8;
const OP_PING = 0x9;
const OP_PONG = 0xa;

export interface ReceivedQuery {
  readonly request: Record<string, unknown>;
  readonly receivedAt: number;
  repliedAt?: number;
}

type ReplyFactory = (request: Record<string, unknown>) => unknown;

interface Frame {
  readonly fin: boolean;
  readonly opcode: number;
  readonly payload: Buffer;
}

export class FakeBridge {
  readonly token: string;
  readonly queries: ReceivedQuery[] = [];
  readonly commands: ReceivedQuery[] = [];
  healthCalls = 0;
  streamConnections = 0;
  activeStreams = 0;

  private server: Server | undefined;
  private readonly sockets = new Set<FakeSocket>();
  private readonly streams = new Set<FakeSocket>();
  private replyFactory: ReplyFactory | undefined;
  private commandFactory: ReplyFactory | undefined;
  private streamRecords: readonly unknown[] | undefined;
  private extraWrongReply = false;
  private dropQueries = 0;
  private dropCommands = 0;
  private delayMs = 0;
  private port = 0;
  private running = false;

  constructor(token = "test-token") {
    this.token = token;
  }

  get url(): string {
    if (!this.running) throw new Error("fake bridge 还没启动");
    return `http://127.0.0.1:${this.port}`;
  }

  async start(): Promise<void> {
    if (this.running) throw new Error("fake bridge 已经启动");
    const server = createServer((request, response) => {
      this.handleHttp(request, response);
    });
    server.on("upgrade", (request, socket, head) => {
      this.handleUpgrade(request, socket, head);
    });
    await new Promise<void>((resolve, reject) => {
      const onError = (error: Error): void => {
        server.off("listening", onListening);
        reject(error);
      };
      const onListening = (): void => {
        server.off("error", onError);
        resolve();
      };
      server.once("error", onError);
      server.once("listening", onListening);
      server.listen(this.port, "127.0.0.1");
    });
    const address = server.address();
    if (!address || typeof address === "string") {
      server.close();
      throw new Error("fake bridge 没拿到端口");
    }
    this.server = server;
    this.port = address.port;
    this.running = true;
  }

  async stop(): Promise<void> {
    if (!this.running) return;
    this.running = false;
    for (const client of [...this.sockets]) client.terminate();
    this.sockets.clear();
    this.streams.clear();
    this.activeStreams = 0;
    const server = this.server;
    this.server = undefined;
    if (server) {
      await new Promise<void>((resolve, reject) => {
        server.close((error) => {
          if (error) reject(error);
          else resolve();
        });
      });
    }
  }

  setReply(reply: unknown): void {
    this.replyFactory = () => reply;
  }

  setReplyFactory(factory: ReplyFactory): void {
    this.replyFactory = factory;
  }

  setCommandReply(reply: unknown): void {
    this.commandFactory = () => reply;
  }

  setCommandReplyFactory(factory: ReplyFactory): void {
    this.commandFactory = factory;
  }

  /** Send a reply for a different request id before every real reply. */
  setExtraWrongReply(enabled: boolean): void {
    this.extraWrongReply = enabled;
  }

  /** Drop the next `count` query connections without replying (a reconnect). */
  dropNextQueries(count: number): void {
    this.dropQueries = count;
  }

  dropNextCommands(count: number): void {
    this.dropCommands = count;
  }

  /** Wait before replying, so tests can observe whether calls are serialized. */
  setReplyDelay(delayMs: number): void {
    this.delayMs = delayMs;
  }

  /** Records sent on every new /v1/stream socket, after the hello record. */
  setStreamRecords(records: readonly unknown[]): void {
    this.streamRecords = records;
  }

  /** Close every open socket, as a game restart would. */
  disconnectSockets(): void {
    for (const client of [...this.sockets]) client.terminate();
    this.sockets.clear();
    this.streams.clear();
    this.activeStreams = 0;
  }

  private handleUpgrade(request: IncomingMessage, socket: Duplex, head: Buffer): void {
    if (!this.authorized(request)) {
      socket.write("HTTP/1.1 401 Unauthorized\r\n\r\n");
      socket.destroy();
      return;
    }
    const key = request.headers["sec-websocket-key"];
    if (typeof key !== "string") {
      socket.write("HTTP/1.1 400 Bad Request\r\n\r\n");
      socket.destroy();
      return;
    }
    const accept = createHash("sha1")
      .update(key + WS_GUID)
      .digest("base64");
    socket.write(
      [
        "HTTP/1.1 101 Switching Protocols",
        "Upgrade: websocket",
        "Connection: Upgrade",
        `Sec-WebSocket-Accept: ${accept}`,
        "",
        "",
      ].join("\r\n"),
    );
    const path = request.url ?? "";
    const client = new FakeSocket(
      socket,
      (text) => {
        void this.handleRequest(client, path, text).catch(() => {
          // The fake only needs to fail the client call; the test asserts that failure.
          client.terminate();
        });
      },
      () => {
        this.sockets.delete(client);
        if (this.streams.delete(client)) {
          this.activeStreams = Math.max(0, this.activeStreams - 1);
        }
      },
    );
    this.sockets.add(client);
    client.sendText(JSON.stringify({ type: "hello" }));
    if (path === "/v1/stream") {
      this.streamConnections += 1;
      this.activeStreams += 1;
      this.streams.add(client);
      for (const record of this.streamRecords ?? []) client.sendText(JSON.stringify(record));
    }
    if (head.length > 0) client.feed(head);
  }

  private handleHttp(request: IncomingMessage, response: ServerResponse): void {
    if (request.method === "GET" && request.url === "/v1/health") {
      this.healthCalls += 1;
      if (!this.authorized(request)) {
        this.sendJson(response, 401, { ok: false });
        return;
      }
      this.sendJson(response, 200, { ok: true });
      return;
    }
    this.sendJson(response, 404, { ok: false });
  }

  private authorized(request: IncomingMessage): boolean {
    return request.headers.authorization === `Bearer ${this.token}`;
  }

  private sendJson(response: ServerResponse, status: number, body: unknown): void {
    response.writeHead(status, { "content-type": "application/json" });
    response.end(JSON.stringify(body));
  }

  private async handleRequest(client: FakeSocket, path: string, raw: string): Promise<void> {
    if (path !== "/v1/query" && path !== "/v1/command") {
      client.close(1008, "unknown path");
      return;
    }
    let request: Record<string, unknown>;
    try {
      const parsed: unknown = JSON.parse(raw);
      if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
        client.close(1003, "not an object");
        return;
      }
      request = parsed as Record<string, unknown>;
    } catch {
      client.close(1003, "not json");
      return;
    }
    const entry: ReceivedQuery = { request, receivedAt: Date.now() };
    const isCommand = path === "/v1/command";
    if (isCommand) this.commands.push(entry);
    else this.queries.push(entry);
    if (isCommand && this.dropCommands > 0) {
      this.dropCommands -= 1;
      client.terminate();
      return;
    }
    if (!isCommand && this.dropQueries > 0) {
      this.dropQueries -= 1;
      client.terminate();
      return;
    }
    if (this.delayMs > 0) await new Promise((resolve) => setTimeout(resolve, this.delayMs));
    if (client.closed) return;
    if (this.extraWrongReply) {
      client.sendText(JSON.stringify({ type: "reply", re: -1, op: request.op, ok: true }));
    }
    const factory = isCommand ? this.commandFactory : this.replyFactory;
    const reply = factory
      ? factory(request)
      : { type: "reply", re: request.id, op: request.op, ok: true };
    client.sendText(JSON.stringify(reply));
    entry.repliedAt = Date.now();
  }
}

/** One upgraded connection; parses masked client frames and writes unmasked server frames. */
class FakeSocket {
  closed = false;
  private buffer = Buffer.alloc(0);
  private fragments: Buffer[] = [];
  private fragmentOpcode = 0;
  private gone = false;

  private readonly socket: Duplex;
  private readonly onText: (text: string) => void;
  private readonly onGone: () => void;

  constructor(socket: Duplex, onText: (text: string) => void, onGone: () => void) {
    this.socket = socket;
    this.onText = onText;
    this.onGone = onGone;
    socket.on("data", (chunk: Buffer) => {
      this.feed(chunk);
    });
    const finish = (): void => {
      if (this.gone) return;
      this.gone = true;
      this.closed = true;
      this.onGone();
    };
    socket.on("close", finish);
    socket.on("error", finish);
  }

  feed(chunk: Buffer): void {
    this.buffer = Buffer.concat([this.buffer, chunk]);
    for (;;) {
      const frame = this.takeFrame();
      if (frame === null) return;
      this.handleFrame(frame);
      if (this.closed) return;
    }
  }

  sendText(text: string): void {
    this.sendFrame(OP_TEXT, Buffer.from(text, "utf8"));
  }

  close(code = 1000, reason = ""): void {
    if (this.closed) return;
    const body = Buffer.alloc(2 + Buffer.byteLength(reason));
    body.writeUInt16BE(code, 0);
    body.write(reason, 2, "utf8");
    this.sendFrame(OP_CLOSE, body);
    this.closed = true;
    this.socket.end();
  }

  terminate(): void {
    this.closed = true;
    this.socket.destroy();
  }

  private takeFrame(): Frame | null {
    if (this.buffer.length < 2) return null;
    const first = this.buffer[0] ?? 0;
    const second = this.buffer[1] ?? 0;
    const fin = (first & 0x80) !== 0;
    const opcode = first & 0x0f;
    const masked = (second & 0x80) !== 0;
    let length = second & 0x7f;
    let offset = 2;
    if (length === 126) {
      if (this.buffer.length < 4) return null;
      length = this.buffer.readUInt16BE(2);
      offset = 4;
    } else if (length === 127) {
      if (this.buffer.length < 10) return null;
      length = Number(this.buffer.readBigUInt64BE(2));
      offset = 10;
    }
    if (!masked || length > 16 * 1024 * 1024) {
      throw new Error("fake bridge 只接受带掩码的小帧");
    }
    if (this.buffer.length < offset + 4 + length) return null;
    const mask = this.buffer.subarray(offset, offset + 4);
    offset += 4;
    const payload = Buffer.from(this.buffer.subarray(offset, offset + length));
    for (let index = 0; index < payload.length; index += 1) {
      payload[index] = (payload[index] ?? 0) ^ (mask[index % 4] ?? 0);
    }
    this.buffer = this.buffer.subarray(offset + length);
    return { fin, opcode, payload };
  }

  private handleFrame(frame: Frame): void {
    if (frame.opcode === OP_CLOSE) {
      this.close(1000);
      return;
    }
    if (frame.opcode === OP_PING) {
      this.sendFrame(OP_PONG, frame.payload);
      return;
    }
    if (frame.opcode === OP_PONG) return;
    if (frame.opcode === OP_BINARY) {
      this.close(1003, "text only");
      return;
    }
    if (frame.opcode === OP_TEXT || frame.opcode === 0x0) {
      if (frame.opcode !== 0x0) {
        this.fragments = [frame.payload];
        this.fragmentOpcode = frame.opcode;
      } else {
        this.fragments.push(frame.payload);
      }
      if (!frame.fin) return;
      const body = Buffer.concat(this.fragments);
      const opcode = this.fragmentOpcode;
      this.fragments = [];
      this.fragmentOpcode = 0;
      if (opcode === OP_TEXT) this.onText(body.toString("utf8"));
    }
  }

  private sendFrame(opcode: number, payload: Buffer): void {
    if (this.closed && opcode !== OP_CLOSE) return;
    const length = payload.length;
    let header: Buffer;
    if (length < 126) {
      header = Buffer.from([0x80 | opcode, length]);
    } else if (length < 65536) {
      header = Buffer.alloc(4);
      header[0] = 0x80 | opcode;
      header[1] = 126;
      header.writeUInt16BE(length, 2);
    } else {
      header = Buffer.alloc(10);
      header[0] = 0x80 | opcode;
      header[1] = 127;
      header.writeBigUInt64BE(BigInt(length), 2);
    }
    this.socket.write(Buffer.concat([header, payload]));
  }
}
