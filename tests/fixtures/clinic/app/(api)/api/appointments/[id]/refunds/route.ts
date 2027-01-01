import { headers } from "next/headers";
import { withSession } from "@/lib/auth";
import { db } from "@/lib/db";

export const POST = withSession<{ params: Promise<{ id: string }> }>(async (req, { params }) => {
  const idempotencyKey = (await headers()).get("Idempotency-Key");
  if (!idempotencyKey) return Response.json({}, { status: 400 });
  const { amount } = await req.json();
  const refund = await db.refund.upsert({
    where: { idempotencyKey },
    create: { idempotencyKey, amount, appointmentId: (await params).id },
    update: {},
  });
  return Response.json(refund, { status: 201 });
});
