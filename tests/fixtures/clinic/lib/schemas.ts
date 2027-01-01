import { z } from "zod";

export const patientInput = z.object({
  fullName: z.string().min(1).max(120),
  bornOn: z.coerce.date().optional(),
});

export const appointmentInput = z.object({
  patientId: z.string(),
  startsAt: z.coerce.date(),
});
