<?php

namespace App\Http\Resources;

use Illuminate\Http\Request;
use Illuminate\Http\Resources\Json\JsonResource;

class WorkOrderResource extends JsonResource
{
    public function toArray(Request $request): array
    {
        return [
            'id' => $this->id,
            'title' => $this->title,
            'priority' => $this->priority,
            'state' => $this->state,
            'dueOn' => $this->due_on,
            'createdBy' => $this->created_by,
            'updatedAt' => $this->updated_at,
        ];
    }
}
