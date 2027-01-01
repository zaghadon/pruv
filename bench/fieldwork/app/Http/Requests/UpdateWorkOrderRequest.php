<?php

namespace App\Http\Requests;

use Illuminate\Foundation\Http\FormRequest;

class UpdateWorkOrderRequest extends FormRequest
{
    public function authorize(): bool
    {
        return $this->user()->can('update', $this->route('workOrder'));
    }

    public function rules(): array
    {
        return [
            'title' => 'sometimes|string|max:120',
            'priority' => 'sometimes|in:low,normal,high',
        ];
    }
}
