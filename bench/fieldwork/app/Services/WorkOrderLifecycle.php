<?php

namespace App\Services;

use App\Enums\WorkOrderState;
use App\Models\WorkOrder;

class WorkOrderLifecycle
{
    public function start(WorkOrder $order): WorkOrder
    {
        abort_unless($order->state === WorkOrderState::Draft, 409, 'Only a draft can start.');
        $order->update(['state' => WorkOrderState::Active]);

        return $order;
    }

    public function finish(WorkOrder $order): WorkOrder
    {
        abort_unless($order->state === WorkOrderState::Active, 409, 'Only active work can finish.');
        $order->state = WorkOrderState::Done;
        $order->save();

        return $order;
    }

    public function void(WorkOrder $order): WorkOrder
    {
        abort_unless(in_array($order->state, [WorkOrderState::Draft, WorkOrderState::Active], true), 409, 'Too late to void.');
        $order->update(['state' => WorkOrderState::Void]);

        return $order;
    }
}
