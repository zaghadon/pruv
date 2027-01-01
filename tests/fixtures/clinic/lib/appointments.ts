import { AppointmentStatus } from "@prisma/client";
import { db } from "./db";

export async function checkIn(id: string, practiceId: string) {
  const { count } = await db.appointment.updateMany({
    where: { id, practiceId, status: AppointmentStatus.BOOKED },
    data: { status: AppointmentStatus.CHECKED_IN },
  });
  return count === 1;
}

export async function complete(id: string, practiceId: string) {
  const appointment = await db.appointment.findFirst({ where: { id, practiceId } });
  if (!appointment) return null;
  if (!["CHECKED_IN"].includes(appointment.status)) throw new Error("Not checked in");
  return db.appointment.update({ where: { id: appointment.id }, data: { status: "COMPLETED" } });
}
