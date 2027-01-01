import { cookies } from "next/headers";
import { db } from "./db";

export type Session = { user: { id: string; practiceId: string; role: string } };

type Handler<C> = (req: Request, ctx: C & { session: Session }) => Promise<Response>;

export function withSession<C>(handler: Handler<C>) {
  return async (req: Request, ctx: C) => {
    const id = (await cookies()).get("sid")?.value;
    const user = id ? await db.staff.findUnique({ where: { id } }) : null;
    if (!user) return Response.json({ error: "Sign in first" }, { status: 401 });
    return handler(req, { ...ctx, session: { user } });
  };
}

export const mayEditPatient = (user: Session["user"], patient: { createdById: string }) =>
  ["owner", "manager"].includes(user.role) || patient.createdById === user.id;
