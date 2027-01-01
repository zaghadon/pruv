<?php

namespace App\Policies;

use App\Enums\Role;
use App\Models\User;
use App\Models\WorkOrder;

class WorkOrderPolicy
{
    public function update(User $user, WorkOrder $workOrder): bool
    {
        return $user->role === Role::Dispatcher || $workOrder->created_by === $user->id;
    }

    public function delete(User $user, WorkOrder $workOrder): bool
    {
        return $this->update($user, $workOrder);
    }
}
