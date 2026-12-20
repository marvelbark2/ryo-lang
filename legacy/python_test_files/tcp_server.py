import asyncio
import signal

HOST = "127.0.0.1"
PORT = 9000

# What the agent returns when it receives "STATUS"
STATUS_REPLY = "OK: CPU 20%\n"

async def handle_client(reader: asyncio.StreamReader, writer: asyncio.StreamWriter):
    peer = writer.get_extra_info("peername")
    print(f"[+] Connection from {peer}")

    try:
        # Read one line (expects \n)
        line = await reader.readline()
        if not line:
            print("[-] Client disconnected without sending data")
            return

        text = line.decode("utf-8", errors="replace")
        print(f"[>] Received: {text!r}")

        if text == "STATUS\n":
            writer.write(STATUS_REPLY.encode("utf-8"))
        elif text.strip() == "STATUS":
            # Be tolerant if client sends "STATUS" without \n but our readline got it anyway
            writer.write(STATUS_REPLY.encode("utf-8"))
        else:
            writer.write(b"ERROR: Unknown command\n")

        await writer.drain()
        print("[<] Replied and closing")

    except Exception as e:
        print(f"[!] Error: {e}")
    finally:
        writer.close()
        await writer.wait_closed()

async def main():
    server = await asyncio.start_server(handle_client, HOST, PORT)
    addrs = ", ".join(str(sock.getsockname()) for sock in server.sockets or [])
    print(f"[*] Agent TCP server listening on {addrs}")
    print("[*] Expected command: 'STATUS\\n'")

    async with server:
        await server.serve_forever()

if __name__ == "__main__":
    # Clean shutdown on Ctrl+C
    try:
        asyncio.run(main())
    except KeyboardInterrupt:
        print("\n[*] Server stopped")