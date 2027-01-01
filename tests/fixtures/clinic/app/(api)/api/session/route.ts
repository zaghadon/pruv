import { z } from "zod";
import { db } from "@/lib/db";
import { verifyPassword } from "@/lib/password";

const credentials = z.object({ email: z.string().email(), password: z.string() });

export async function POST(req: Request) {
  const { email, password } = credentials.parse(await req.json());
  const user = await db.staff.findUnique({ where: { email } });
  if (!user || !(await verifyPassword(password, user.passwordHash))) return Response.json({}, { status: 401 });
  return Response.json({ ok: true }, { headers: { "Set-Cookie": `sid=${user.id}; HttpOnly` } });
}
