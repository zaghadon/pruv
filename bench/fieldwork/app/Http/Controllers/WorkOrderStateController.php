<?php

namespace App\Http\Controllers;

use App\Http\Resources\WorkOrderResource;
use App\Models\WorkOrder;
use App\Services\WorkOrderLifecycle;

class WorkOrderStateController extends Controller
{
    public function __construct(private WorkOrderLifecycle $lifecycle) {}

    public function start(WorkOrder $workOrder)
    {
        return WorkOrderResource::make($this->lifecycle->start($workOrder));
    }

    public function finish(WorkOrder $workOrder)
    {
        return WorkOrderResource::make($this->lifecycle->finish($workOrder));
    }

    public function void(WorkOrder $workOrder)
    {
        return WorkOrderResource::make($this->lifecycle->void($workOrder));
    }
}
