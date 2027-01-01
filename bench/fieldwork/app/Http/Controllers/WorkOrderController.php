<?php

namespace App\Http\Controllers;

use App\Http\Requests\StoreWorkOrderRequest;
use App\Http\Requests\UpdateWorkOrderRequest;
use App\Http\Resources\WorkOrderResource;
use App\Models\WorkOrder;
use Illuminate\Support\Facades\Gate;

class WorkOrderController extends Controller
{
    public function index()
    {
        return WorkOrderResource::collection(WorkOrder::latest('id')->paginate(25));
    }

    public function store(StoreWorkOrderRequest $request)
    {
        $order = WorkOrder::create([
            'title' => $request->validated('title'),
            'priority' => $request->validated('priority'),
            'due_on' => $request->validated('dueOn'),
            'created_by' => $request->user()->id,
        ]);

        return WorkOrderResource::make($order)->response()->setStatusCode(201);
    }

    public function show(WorkOrder $workOrder)
    {
        return WorkOrderResource::make($workOrder);
    }

    public function update(UpdateWorkOrderRequest $request, WorkOrder $workOrder)
    {
        $workOrder->fill($request->validated())->save();

        return WorkOrderResource::make($workOrder);
    }

    public function destroy(WorkOrder $workOrder)
    {
        Gate::authorize('delete', $workOrder);
        $workOrder->delete();

        return response()->noContent();
    }
}
